// Background ZIP I/O only. Never owns a VM, image manager, renderer, or first frame.
importScripts('fflate.js', 'resource-cache.js');
const CHUNK = 256 * 1024;
const controllers = new Map();
let disk;
const blocks = new Map(), BLOCK_LIMIT = 8 * 1024 * 1024;
let blockBytes = 0;
const sha256 = async bytes => Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), byte => byte.toString(16).padStart(2, '0')).join('');
const crcTable = Uint32Array.from({ length: 256 }, (_, value) => {
    for (let i = 0; i < 8; i++) value = (value >>> 1) ^ ((value & 1) ? 0xedb88320 : 0);
    return value >>> 0;
});
function verified(bytes, task) {
    if (!(bytes instanceof Uint8Array) || bytes.length !== task.size) return false;
    if (task.crc == null) return true;
    let crc = -1;
    for (const byte of bytes) crc = (crc >>> 8) ^ crcTable[(crc ^ byte) & 255];
    return ((crc ^ -1) >>> 0) === task.crc;
}
const pause = () => new Promise(resolve => setTimeout(resolve, 32));
self.onmessage = async ({ data: task }) => {
    if (task.type === 'cancel') { controllers.get(task.id)?.abort(); return; }
    const controller = new AbortController(), { signal } = controller;
    controllers.set(task.id, controller);
    const started = performance.now(), timings = [];
    const measure = (stage, at, detail = {}) => timings.push({ stage, ms: performance.now() - at, ...detail });
    try {
        if (task.type === 'configure') {
            blocks.clear(); blockBytes = 0;
            disk = task.cacheEnabled !== false && task.game && task.version ? new SiglusResourceCache(task.game, task.version, task.limit) : null;
            await disk?.ready;
            if (disk && task.index) await disk.put('index-v1', new TextEncoder().encode(JSON.stringify(task.index)), signal);
            self.postMessage({ id: task.id, stats: await disk?.stats() }); return;
        }
        if (task.type === 'clear') { await disk?.clear(); self.postMessage({ id: task.id }); return; }
        if (task.type === 'stats') { self.postMessage({ id: task.id, stats: await disk?.stats() }); return; }
        const { id, url, offset, packed, size, method, identity } = task;
        if (![offset, packed, size].every(Number.isSafeInteger) || offset < 0 || packed < 1 || size < 1
            || !Number.isSafeInteger(offset + packed) || size > 32 * 1024 * 1024 || packed > 32 * 1024 * 1024 || ![0, 8].includes(method)) throw Error('Invalid background resource');
        if (task.type === 'store') {
            if (!verified(task.bytes, task)) throw Error('Observed resource size/CRC mismatch');
            const stored = await disk?.put(identity, task.bytes, signal);
            self.postMessage({ id, stored: !!stored }); return;
        }
        let at = performance.now(), bytes = identity && await disk?.get(identity);
        if (bytes && !verified(bytes, task)) {
            console.warn('[Siglus resources] corrupt persistent resource', task.path || identity);
            await disk.remove(identity); bytes = null;
        }
        measure('persistent-read', at, { hit: !!bytes });
        let source = bytes ? 'persistent' : 'network';
        // Candidate optimization: one immutable <=1 MiB block can serve many
        // tiny script-referenced members. Original ZIPs and larger objects keep
        // the existing checkpointed Range path. No partial block is retained.
        if (!bytes && method === 0 && /^[0-9a-f]{64}$/.test(task.object || '')
            && Number.isSafeInteger(task.total) && task.total > 0 && task.total <= 1024 * 1024
            && offset + size <= task.total && packed === size) {
            const key = `runtime-block-v1:${task.object}:${task.total}`;
            let block = blocks.get(key);
            source = 'block-memory';
            if (!block) {
                source = 'block-persistent';
                block = await disk?.get(key);
                if (block && (block.length !== task.total || await sha256(block) !== task.object)) {
                    await disk.remove(key); block = undefined;
                }
                if (!block) {
                    source = 'network';
                    at = performance.now();
                    const response = await fetch(url, { headers: { Range: `bytes=0-${task.total - 1}`, 'If-Match': `"${task.object}"` }, signal, priority: 'low' });
                    if (response.status !== 206 || response.headers.get('content-range') !== `bytes 0-${task.total - 1}/${task.total}`
                        || response.headers.get('etag') !== `"${task.object}"`) throw Error('Invalid runtime block Range');
                    block = new Uint8Array(await response.arrayBuffer());
                    measure('network-request', at, { bytes: block.length });
                    if (block.length !== task.total || await sha256(block) !== task.object) throw Error('Runtime block SHA-256 mismatch');
                    signal.throwIfAborted();
                    await disk?.put(key, block, signal);
                    // Keep the existing ~8 MiB/s background network budget.
                    await new Promise(resolve => setTimeout(resolve, Math.ceil(block.length / 8192)));
                }
                signal.throwIfAborted();
                while (blocks.size && blockBytes + block.length > BLOCK_LIMIT) {
                    const oldest = blocks.keys().next().value;
                    blockBytes -= blocks.get(oldest).length; blocks.delete(oldest);
                }
                blocks.set(key, block); blockBytes += block.length;
            } else { blocks.delete(key); blocks.set(key, block); }
            bytes = block.slice(offset, offset + size);
            if (!verified(bytes, task)) throw Error('Background resource size/CRC mismatch');
            measure('runtime-block-read', started, { source });
        }
        if (!bytes) {
            const compressed = new Uint8Array(packed), partialKey = `partial:${identity}`;
            let partial, validator = task.etag || '', total = task.total;
            try {
                const saved = identity && await disk?.get(partialKey);
                if (saved) partial = JSON.parse(new TextDecoder().decode(saved));
            } catch (_) { /* optional checkpoint */ }
            if (partial?.chunk === CHUNK && partial.etag && !partial.etag.startsWith('W/')
                && (!validator || partial.etag === validator) && (total == null || partial.total === total)) {
                validator = partial.etag; total = partial.total;
            }
            const segments = [];
            at = performance.now();
            for (let cursor = 0; cursor < packed; cursor += CHUNK) {
                signal.throwIfAborted();
                const count = Math.min(CHUNK, packed - cursor), first = offset + cursor, last = first + count - 1;
                let segmentKey = validator && identity ? JSON.stringify(['segment', identity, first, last, total, validator]) : null;
                let segment = segmentKey && await disk?.get(segmentKey);
                if (segment?.length !== count) segment = null;
                if (!segment) {
                    const headers = { Range: `bytes=${first}-${last}` };
                    if (validator) headers['If-Match'] = validator;
                    const requestAt = performance.now();
                    const response = await fetch(url, { headers, signal, priority: 'low' });
                    const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get('content-range') || '');
                    const currentTotal = range && Number(range[3]), etag = response.headers.get('etag') || '';
                    if (response.status !== 206 || !range || Number(range[1]) !== first || Number(range[2]) !== last
                        || !Number.isSafeInteger(currentTotal) || currentTotal <= last || (total != null && total !== currentTotal)) throw Error('Invalid background Content-Range');
                    if (validator && validator !== etag) {
                        await disk?.remove(partialKey);
                        throw Error('Resource validator changed');
                    }
                    if (packed > count && (!etag || etag.startsWith('W/'))) throw Error('Segmented Range requires a strong ETag');
                    validator ||= etag; total = currentTotal;
                    segment = new Uint8Array(await response.arrayBuffer());
                    measure('network-request', requestAt, { bytes: segment.length });
                    if (segment.length !== count) throw Error('Truncated background Range');
                    signal.throwIfAborted();
                    if (identity && disk && validator && !validator.startsWith('W/')) {
                        segmentKey = JSON.stringify(['segment', identity, first, last, total, validator]);
                        await disk.put(segmentKey, segment, signal);
                        await disk.put(partialKey, new TextEncoder().encode(JSON.stringify({ etag: validator, total, chunk: CHUNK })), signal);
                    }
                    // At most ~8 MiB/s, one request/decompression job at a time.
                    await pause();
                }
                compressed.set(segment, cursor);
                if (segmentKey) segments.push(segmentKey);
            }
            measure('network', at, { bytes: packed });
            signal.throwIfAborted(); at = performance.now();
            bytes = method === 0 ? compressed : fflate.inflateSync(compressed, { out: new Uint8Array(size) });
            measure('zip-inflate-worker', at);
            if (!verified(bytes, task)) {
                await disk?.remove(partialKey);
                for (const key of segments) await disk?.remove(key);
                throw Error('Background resource size/CRC mismatch');
            }
            signal.throwIfAborted(); at = performance.now();
            if (disk && identity) {
                await disk.put(identity, bytes, signal);
                for (const key of segments) await disk.remove(key);
                await disk.remove(partialKey);
            }
            measure('persistent-write', at);
        }
        signal.throwIfAborted(); measure('worker-total', started);
        self.postMessage({ id, bytes, source, timings }, [bytes.buffer]);
    } catch (error) {
        self.postMessage({ id: task.id, error: error.message || String(error), cancelled: signal.aborted, timings });
    } finally { controllers.delete(task.id); }
};
