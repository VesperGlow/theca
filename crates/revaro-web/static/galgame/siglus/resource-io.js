// Demand reads suspend WASM through JSPI. Optional disk reads have an 8 ms
// deadline; storage initialization and writes never gate engine readiness.
export function createResourceIO({ archiveUrl, perf, retain, lookup }) {
    const pending = new Map(), blocks = new Map();
    const flags = new URLSearchParams(location.search);
    const BLOCK_LIMIT = 8 * 1024 * 1024, CHUNK = 256 * 1024;
    let disk, ready = false, background, blockBytes = 0;
    const identity = f => JSON.stringify([f.path, f.runtime?.sha256, f.offset, f.packed, f.size, f.method, f.crc, f.content_version]);
    const table = Uint32Array.from({ length: 256 }, (_, value) => {
        for (let i = 0; i < 8; i++) value = (value >>> 1) ^ ((value & 1) ? 0xedb88320 : 0);
        return value >>> 0;
    });
    const hex = bytes => Array.from(bytes, value => value.toString(16).padStart(2, '0')).join('');
    async function verify(bytes, file) {
        if (bytes.length !== file.size) throw Error(`Resource length mismatch: ${file.path}`);
        if (file.runtime?.sha256) {
            if (hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))) !== file.runtime.sha256) throw Error(`Resource SHA-256 mismatch: ${file.path}`);
        } else if (file.crc != null) {
            let crc = -1;
            for (const byte of bytes) crc = (crc >>> 8) ^ table[(crc ^ byte) & 255];
            if (((crc ^ -1) >>> 0) !== file.crc) throw Error(`Resource CRC mismatch: ${file.path}`);
        }
        return bytes;
    }
    async function range(file, offset, count, signal, low) {
        const started = performance.now(), end = offset + count - 1;
        const headers = { Range: `bytes=${offset}-${end}` };
        const validator = file.runtime?.object ? `"${file.runtime.object}"` : file.etag;
        if (validator) headers['If-Match'] = validator;
        const response = await fetch(file.url || archiveUrl, { headers, signal, priority: low ? 'low' : 'high' });
        const value = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get('content-range') || '');
        if (response.status !== 206 || !value || Number(value[1]) !== offset || Number(value[2]) !== end
            || !Number.isSafeInteger(Number(value[3])) || Number(value[3]) <= end
            || (file.total != null && Number(value[3]) !== file.total)
            || (validator && response.headers.get('etag') !== validator)) throw Error(`Invalid resource Range (${response.status}): ${file.path}`);
        const bytes = new Uint8Array(await response.arrayBuffer());
        if (bytes.length !== count) throw Error(`Truncated resource: ${file.path}`);
        perf.record('network-wait', performance.now() - started, { path: file.path, bytes: count, source: file.runtime ? 'runtime' : 'original' });
        return bytes;
    }
    async function network(file, signal, low) {
        if (![file.offset, file.packed, file.size].every(Number.isSafeInteger) || file.offset < 0 || file.packed < 0 || file.size < 0
            || !Number.isSafeInteger(file.offset + file.packed) || file.packed > 512 * 1024 * 1024 || file.size > 512 * 1024 * 1024) throw Error(`Invalid resource: ${file.path}`);
        if (!file.packed) return verify(new Uint8Array(), file);
        let bytes;
        if (file.runtime && file.total <= 1024 * 1024) {
            // One verified block serves many small configuration/index members.
            const key = file.runtime.object;
            let block = blocks.get(key);
            if (!block) {
                block = await range(file, 0, file.total, signal, low);
                await verify(block, { path: key, size: file.total, runtime: { sha256: key } });
                while (blocks.size && blockBytes + block.length > BLOCK_LIMIT) {
                    const oldest = blocks.keys().next().value;
                    blockBytes -= blocks.get(oldest).length; blocks.delete(oldest);
                }
                blocks.set(key, block); blockBytes += block.length;
            } else { blocks.delete(key); blocks.set(key, block); }
            bytes = block.slice(file.offset, file.offset + file.size);
        } else if (file.runtime && (ready || low) && file.packed > CHUNK) {
            // Immutable object hashes bind each checkpoint to this exact content.
            // Segments have separate keys and are never published as resources.
            bytes = new Uint8Array(file.packed);
            const keys = [];
            for (let cursor = 0; cursor < file.packed; cursor += CHUNK) {
                signal.throwIfAborted();
                const count = Math.min(CHUNK, file.packed - cursor);
                const key = JSON.stringify(['segment-v2', file.runtime.object, file.total, file.offset + cursor, count]);
                let segment = await diskRead(key);
                if (segment?.length !== count) {
                    segment = await range(file, file.offset + cursor, count, signal, low);
                    if (low) {
                        if (ready) await disk.put(key, segment, signal);
                        await new Promise(resolve => setTimeout(resolve, 64));
                    }
                }
                signal.throwIfAborted(); bytes.set(segment, cursor); keys.push(key);
            }
            try { await verify(bytes, file); }
            catch (error) { for (const key of keys) void disk.remove(key); throw error; }
            // Keep checkpoints until the complete resource is durably stored.
        } else bytes = await range(file, file.offset, file.packed, signal, low);
        if (file.method === 8) {
            const started = performance.now();
            bytes = new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(new DecompressionStream('deflate-raw'))).arrayBuffer());
            perf.record('zip-decompress-stream', performance.now() - started, { path: file.path });
        } else if (file.method !== 0) throw Error(`Unsupported resource method: ${file.method}`);
        return verify(bytes, file);
    }
    async function diskRead(key) {
        if (!ready) return undefined;
        let timer;
        try {
            return await Promise.race([disk.get(key), new Promise(resolve => { timer = setTimeout(resolve, 8); })]);
        } catch (error) { console.warn('[Siglus VFS] cache read bypass', String(error)); }
        finally { clearTimeout(timer); }
    }
    function read(file, low = false) {
        const hit = lookup(file);
        if (hit) return Promise.resolve(hit);
        const existing = pending.get(file.path);
        if (existing && !existing.controller.signal.aborted) {
            if (!low && existing.low) {
                existing.low = false; background = undefined;
                clearTimeout(existing.timeout); existing.timeout = setTimeout(() => existing.controller.abort(), 30000);
            }
            return existing.promise;
        }
        const controller = new AbortController(), task = { controller, low, file };
        task.timeout = setTimeout(() => controller.abort(), low ? 8000 : 30000);
        if (low) background = task;
        task.promise = (async () => {
            const started = performance.now(), key = identity(file);
            let bytes = await diskRead(key), hit = false;
            if (bytes) {
                try { await verify(bytes, file); hit = true; }
                catch (error) {
                    bytes = undefined; void disk.remove(key);
                    console.warn('[Siglus VFS] corrupt cache bypass', file.path, String(error));
                }
            }
            if (!bytes) {
                try { bytes = await network(file, controller.signal, task.low); }
                catch (error) {
                    if (controller.signal.aborted || !file.fallback) throw error;
                    console.warn('[Siglus VFS] runtime bypass', file.path, String(error));
                    perf.record('runtime-bypass', 0, { path: file.path, error: String(error) });
                    bytes = await network(file.fallback, controller.signal, task.low);
                }
            }
            controller.signal.throwIfAborted();
            retain(file, bytes);
            if (hit) perf.record('persistent-hit', performance.now() - started, { path: file.path });
            else if (ready) {
                disk.put(key, bytes).then(async stored => {
                    if (!stored || !file.runtime) return;
                    for (let cursor = 0; cursor < file.packed; cursor += CHUNK) {
                        await disk.remove(JSON.stringify(['segment-v2', file.runtime.object, file.total, file.offset + cursor, Math.min(CHUNK, file.packed - cursor)]));
                    }
                }).catch(error => console.warn('[Siglus VFS] cache write bypass', String(error)));
            }
            perf.record('resource-read', performance.now() - started, { path: file.path, bytes: bytes.length });
            return bytes;
        })().finally(() => {
            clearTimeout(task.timeout);
            if (pending.get(file.path) === task) pending.delete(file.path);
            if (background === task) background = undefined;
        });
        pending.set(file.path, task);
        return task.promise;
    }
    return {
        read(file) { if (background?.file.path !== file.path) background?.controller.abort(); return read(file); },
        prefetch: file => read(file, true),
        cancel(except) { if (background?.file.path !== except?.path) background?.controller.abort(); },
        cancelRead(file) { pending.get(file.path)?.controller.abort(); },
        async start(meta) {
            if (flags.get('cache') === 'off') return;
            try {
                await import('./resource-cache.js');
                disk = new SiglusResourceCache(meta.game_id || meta.save_space, meta.runtime_version || meta.content_version);
                await disk.ready; ready = !!disk.cache;
            } catch (error) { console.warn('[Siglus VFS] persistent cache bypass', String(error)); }
        },
        dispose() { for (const task of pending.values()) task.controller.abort(); },
    };
}
