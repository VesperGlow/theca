// I/O, ZIP inflation and native G00 decoding stay off the VM's main thread.
importScripts('fflate.js', 'resource-cache.js');
const crcTable = Uint32Array.from({ length: 256 }, (_, value) => {
    for (let i = 0; i < 8; i++) value = (value >>> 1) ^ ((value & 1) ? 0xedb88320 : 0);
    return value >>> 0;
});
const controllers = new Map();
let disk, decoder;
async function imageDecoder() {
    decoder ||= import('./pkg/game_launcher.js').then(async engine => { await engine.default(); return engine; });
    return decoder;
}
function verified(bytes, task) {
    if (bytes.length !== task.size) return false;
    if (task.crc == null) return true;
    let crc = -1;
    for (let i = 0; i < bytes.length; i++) crc = (crc >>> 8) ^ crcTable[(crc ^ bytes[i]) & 255];
    return ((crc ^ -1) >>> 0) === task.crc;
}
async function cacheWholeResource(task, controller, measure) {
    if (!disk) return false;
    const start = performance.now();
    let reader, cursor = 0, checksum = -1, unpacked = 0, validator = task.etag || '', sourceTotal;
    const stream = new ReadableStream({
        start(output) {
            const accept = chunk => {
                unpacked += chunk.length;
                if (unpacked > task.size) throw Error('Prefetch size/CRC mismatch');
                for (let i = 0; i < chunk.length; i++) checksum = (checksum >>> 8) ^ crcTable[(checksum ^ chunk[i]) & 255];
                output.enqueue(chunk);
            };
            const inflater = task.method === 8 ? new fflate.Inflate(accept) : null;
            reader = { output, accept, inflater };
        },
        async pull(output) {
            try {
                controller.signal.throwIfAborted();
                const count = Math.min(256 * 1024, task.packed - cursor), first = task.offset + cursor, last = first + count - 1;
                const headers = { Range: `bytes=${first}-${last}` };
                if (validator) headers['If-Match'] = validator;
                const response = await fetch(task.url, { headers, signal: controller.signal });
                const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get('content-range') || '');
                const total = range && Number(range[3]), etag = response.headers.get('etag') || '';
                if (response.status !== 206 || !range || Number(range[1]) !== first || Number(range[2]) !== last
                    || !Number.isSafeInteger(total) || total <= last || (task.total != null && total !== task.total)
                    || (sourceTotal != null && sourceTotal !== total) || (validator && validator !== etag)
                    || (task.packed > count && !etag)) throw Error('Invalid full-cache Range or validator');
                sourceTotal = total; validator ||= etag;
                const bytes = new Uint8Array(await response.arrayBuffer());
                if (bytes.length !== count) throw Error('Truncated prefetch resource');
                cursor += count;
                if (reader.inflater) reader.inflater.push(bytes, cursor === task.packed);
                else reader.accept(bytes);
                if (cursor === task.packed) {
                    if (unpacked !== task.size || (task.crc != null && ((checksum ^ -1) >>> 0) !== task.crc)) throw Error('Prefetch size/CRC mismatch');
                    output.close();
                }
            } catch (error) { output.error(error); }
        },
        cancel() { controller.abort(); },
    });
    const stored = await disk.put(task.identity, stream, controller.signal, task.size);
    measure('full-cache-stream', start, { bytes: task.size, stored });
    return stored;
}
self.onmessage = async ({ data: task }) => {
    if (task.type === 'cancel') { controllers.get(task.id)?.abort(); return; }
    const controller = new AbortController();
    controllers.set(task.id, controller);
    const started = performance.now(), timings = [];
    const measure = (stage, start, extra = {}) => timings.push({ stage, ms: performance.now() - start, ...extra });
    try {
        if (task.type === 'configure') {
            disk = new SiglusResourceCache(task.game, task.version, task.limit);
            await disk.ready;
            self.postMessage({ id: task.id, stats: await disk.stats() }); return;
        }
        if (task.type === 'clear') { await disk?.clear(); self.postMessage({ id: task.id, stats: await disk?.stats() }); return; }
        if (task.type === 'stats') { self.postMessage({ id: task.id, stats: await disk?.stats() }); return; }
        if (task.type === 'limit') { if (disk) await disk.setLimit(task.limit); self.postMessage({ id: task.id }); return; }
        const { id, url, offset, packed, size, method, crc, identity } = task;
        if (![offset, packed, size].every(Number.isSafeInteger) || offset < 0 || packed < 1 || size < 1
            || !Number.isSafeInteger(offset + packed) || (!task.diskOnly && (size > 512 * 1024 * 1024 || packed > 512 * 1024 * 1024)) || ![0, 8].includes(method)) throw Error('Invalid prefetch resource');
        if (task.diskOnly) {
            if (await disk?.has(identity, size)) { self.postMessage({ id, stored: true, source: 'persistent', timings }); return; }
            const stored = await cacheWholeResource(task, controller, measure);
            controller.signal.throwIfAborted();
            self.postMessage({ id, stored, timings }); return;
        }
        let source = 'network', bytes;
        let start = performance.now();
        if (identity && disk) bytes = await disk.get(identity);
        if (bytes && !verified(bytes, task)) { await disk.remove(identity); bytes = null; }
        measure('persistent-read', start, { hit: !!bytes });
        if (bytes) source = 'persistent';
        else {
            const compressed = new Uint8Array(packed);
            // Bounded, exact ranges; no response for one interval is reused for another.
            // A changed validator, missing Content-Range or 200 response is never cached.
            let validator = task.etag || '', total;
            start = performance.now();
            for (let at = 0; at < packed; at += 4 * 1024 * 1024) {
                const count = Math.min(4 * 1024 * 1024, packed - at), first = offset + at, last = first + count - 1;
                const headers = { Range: `bytes=${first}-${last}` };
                if (validator) headers['If-Match'] = validator;
                const response = await fetch(url, { headers, signal: controller.signal });
                if (response.status !== 206) throw Error(`Prefetch Range failed (${response.status})`);
                const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(response.headers.get('content-range') || '');
                const rangeTotal = range && Number(range[3]);
                if (!range || Number(range[1]) !== first || Number(range[2]) !== last || !Number.isSafeInteger(rangeTotal)
                    || rangeTotal <= last || (total !== undefined && total !== rangeTotal)
                    || (task.total != null && task.total !== rangeTotal)) throw Error('Invalid prefetch Content-Range');
                total = rangeTotal;
                const etag = response.headers.get('etag') || '';
                if (packed > count && !etag) throw Error('Segmented Range requires an ETag');
                if (validator && validator !== etag) throw Error('Game resource changed; reload the player');
                validator ||= etag;
                const segment = new Uint8Array(await response.arrayBuffer());
                if (segment.length !== count) throw Error('Truncated prefetch resource');
                compressed.set(segment, at);
            }
            measure('network', start, { bytes: packed });
            start = performance.now();
            bytes = method === 0 ? compressed : fflate.inflateSync(compressed, { out: new Uint8Array(size) });
            measure('zip-inflate', start);
            start = performance.now();
            if (!verified(bytes, { size, crc })) throw Error('Prefetch size/CRC mismatch');
            measure('resource-verify', start);
        }
        controller.signal.throwIfAborted();
        let album, decodeError;
        if (task.decode) {
            start = performance.now();
            try {
                const engine = await imageDecoder();
                controller.signal.throwIfAborted();
                album = engine.siglus_wasm_decode_image(bytes, task.extension);
            } catch (error) {
                if (controller.signal.aborted) throw error;
                decodeError = error.message || String(error);
            }
            measure('image-decode-worker', start, { error: decodeError });
        }
        // Publishing only after verification also makes interrupted full-cache jobs resumable.
        start = performance.now();
        const stored = source === 'persistent' || (identity && disk ? await disk.put(identity, bytes, controller.signal) : false);
        measure('persistent-write', start, { stored });
        controller.signal.throwIfAborted();
        measure('worker-total', started);
        const transfers = [bytes.buffer];
        if (album) for (const frame of album.frames) transfers.push(frame.rgba.buffer);
        self.postMessage({ id, bytes: task.diskOnly ? undefined : bytes, album, source, stored, timings }, task.diskOnly ? [] : transfers);
    } catch (error) {
        self.postMessage({ id: task.id, error: error.message || String(error), cancelled: controller.signal.aborted, timings });
    } finally { controllers.delete(task.id); }
};
