// Scheduling around the existing synchronous VFS and engine-owned texture cache.
export function createResourceLoader({ files, archiveUrl, cache, retain, perf }) {
    const requests = new Map(), inFlight = new Map(), queued = [], failed = new Set();
    const decoded = new Map(), decodeFailed = new Set(), warmQueue = [];
    const warmPaths = new Map();
    const configPaths = [];
    const configFiles = new Set();
    let scenePaths = new Set();
    for (const [path, file] of files) { if (!warmPaths.has(file.path) || path.endsWith('.g00')) warmPaths.set(file.path, path); }
    const DECODE_LIMIT = 96 * 1024 * 1024, READ_LIMIT = 32 * 1024 * 1024;
    let decodedBytes = 0, serial = 0, active = 0, scene = '', epoch = 0, timer, disabled = false;
    let diskAvailable = false, game = '', version = '', job, changing = false, transitionAt, waitingAt, sceneTimer;
    let worker;
    try { if (globalThis.Worker) worker = new Worker(new URL('./resource-worker.js', import.meta.url)); } catch (_) { disabled = true; }
    function rpc(task, file) {
        if (!worker || disabled) {
            const error = 'Resource Worker unavailable';
            console.error('[Siglus resources] background load unavailable; using synchronous fallback', {
                stage: task.type || 'resource', path: file?.path, error,
            });
            return Promise.resolve({ error });
        }
        return new Promise(resolve => {
            const id = ++serial;
            const timeout = setTimeout(() => {
                worker.postMessage({ type: 'cancel', id });
                inFlight.delete(id);
                const error = 'Resource Worker timed out';
                console.error('[Siglus resources] background load timed out; using synchronous fallback', {
                    stage: task.type || 'resource', path: file?.path, error,
                });
                resolve({ error });
            }, task.diskOnly ? 300000 : 30000);
            inFlight.set(id, { resolve, timeout, file, diskOnly: task.diskOnly });
            try { worker.postMessage({ ...task, id }); } catch (error) {
                clearTimeout(timeout); inFlight.delete(id);
                console.error('[Siglus resources] background load could not start; using synchronous fallback', {
                    stage: task.type || 'resource', path: file?.path, error: error.message,
                });
                resolve({ error: error.message });
            }
        });
    }
    if (worker) {
        worker.onmessage = ({ data }) => {
            const entry = inFlight.get(data.id);
            if (!entry) return;
            clearTimeout(entry.timeout); inFlight.delete(data.id);
            for (const timing of data.timings || []) perf.record(timing.stage, timing.ms, { path: entry.file?.path, ...timing });
            entry.resolve(data);
        };
        worker.onerror = event => {
            event.preventDefault(); disabled = true;
            console.error('[Siglus resources] Worker failed; using synchronous fallback', event.message || event.error || event);
            for (const entry of inFlight.values()) { clearTimeout(entry.timeout); entry.resolve({ error: 'Resource Worker failed' }); }
            inFlight.clear(); worker.terminate();
            for (const entry of queued.splice(0)) { requests.delete(entry.file.path); entry.resolve(); }
        };
    }
    function identity(file) { return JSON.stringify([file.path, file.offset, file.packed, file.size, file.method, file.crc, file.content_version, file.etag]); }
    function pathKey(path) { return String(path).replaceAll('\\', '/').replace(/^\.\//, '').replace(/^\//, '').toLowerCase(); }
    function getFile(path) { return files.get(pathKey(path)); }
    globalThis.siglusCanonicalResourcePath = path => {
        const file = getFile(path);
        return file ? warmPaths.get(file.path) : undefined;
    };
    const isImage = file => /\.(g00|g01|g02|png|jpe?g|bmp|dds)$/i.test(file.path);
    function hasDecoded(file) { return decoded.has(file.path) || decodeFailed.has(file.path) || !isImage(file); }
    function addAlbum(file, album) {
        if (!album || album.byteLength > DECODE_LIMIT) return;
        while (decodedBytes + album.byteLength > DECODE_LIMIT && decoded.size) {
            const [key, oldest] = decoded.entries().next().value;
            decoded.delete(key); decodedBytes -= oldest.byteLength;
        }
        const old = decoded.get(file.path);
        if (old) decodedBytes -= old.byteLength;
        decoded.delete(file.path); decoded.set(file.path, album); decodedBytes += album.byteLength;
        if (!warmQueue.includes(file.path)) warmQueue.push(file.path);
    }
    async function load(file, options = {}) {
        const taskEpoch = epoch;
        const data = await rpc({ url: new URL(file.url || archiveUrl, location.href).href,
            offset: file.offset, packed: file.packed, size: file.size, method: file.method, crc: file.crc,
            total: file.total, etag: file.etag, identity: identity(file), decode: !options.diskOnly && isImage(file),
            extension: file.path.split('.').pop().toLowerCase(), diskOnly: options.diskOnly }, file);
        if (taskEpoch !== epoch || data.cancelled) return data;
        if (data.error) {
            failed.add(file.path);
            console.error('[Siglus resources] background resource failed; using synchronous fallback', {
                path: file.path, error: data.error, cancelled: data.cancelled,
            });
            perf.record('prefetch-failed', 0, { path: file.path, error: data.error });
        }
        else if (!options.diskOnly) {
            retain(file, data.bytes); addAlbum(file, data.album);
            // A decoder refusal keeps bytes usable and prevents repeated speculative retries.
            if (isImage(file) && !data.album) decodeFailed.add(file.path);
            perf.record('resource-ready', 0, { path: file.path, source: data.source });
        }
        return data;
    }
    function pump() {
        timer = undefined;
        if (document.hidden || changing) return;
        while (active < 2 && queued.length) {
            const entry = queued.shift(); active++;
            load(entry.file).finally(() => {
                requests.delete(entry.file.path); active--; entry.resolve(); schedule();
            });
        }
    }
    function schedule() {
        if (timer || !queued.length || disabled) return;
        timer = setTimeout(pump, 0);
    }
    function request(file, urgent = false) {
        const readLimit = file && /\.ovk$/i.test(file.path) ? 64 * 1024 * 1024 : READ_LIMIT;
        if (!file || file.size <= 0 || file.size > readLimit || file.packed > readLimit || failed.has(file.path) || !worker || disabled || changing) return false;
        if ((isImage(file) && decoded.has(file.path)) || (cache.has(file.path) && hasDecoded(file))) return false;
        if (requests.has(file.path)) {
            if (urgent) { const at = queued.findIndex(entry => entry.file === file); if (at > 0) queued.unshift(queued.splice(at, 1)[0]); }
            return true;
        }
        // Background lookahead is bounded, and urgent script dependencies take priority.
        if (!urgent && (queued.length >= 12 || queued.reduce((sum, entry) => sum + entry.file.size, 0) + file.size > READ_LIMIT)) return false;
        let resolve;
        const promise = new Promise(done => { resolve = done; });
        requests.set(file.path, promise);
        const entry = { file, resolve };
        if (urgent) queued.unshift(entry); else queued.push(entry);
        schedule(); return true;
    }
    function cancelSpeculation() {
        for (const entry of queued.splice(0)) { requests.delete(entry.file.path); entry.resolve(); }
        // Abort obsolete in-flight network/decode work. Finished data stays in the LRU.
        for (const [id, entry] of inFlight) if (entry.file) worker?.postMessage({ type: 'cancel', id });
        warmQueue.length = 0;
    }
    globalThis.siglusPrefetchResources = json => {
        const hint = JSON.parse(json);
        if (!hint.urgent) scenePaths = new Set((hint.paths || []).map(path => getFile(path)?.path));
        else for (const path of hint.paths || []) scenePaths.add(getFile(path)?.path);
        if (!hint.urgent && scene !== hint.scene) {
            scene = hint.scene;
            // Short system farcalls often return to the same scene next frame.
            // Let those reads finish; cancel obsolete work only after the new
            // scene remains current, retaining its explicitly referenced files.
            clearTimeout(sceneTimer);
            sceneTimer = setTimeout(() => {
                for (let i = queued.length - 1; i >= 0; i--) {
                    const entry = queued[i];
                    if (!scenePaths.has(entry.file.path) && !configFiles.has(entry.file.path)) { queued.splice(i, 1); requests.delete(entry.file.path); entry.resolve(); }
                }
                for (const [id, entry] of inFlight) {
                    if (entry.file && !entry.diskOnly && !scenePaths.has(entry.file.path) && !configFiles.has(entry.file.path) && !globalThis.siglusResourcesPending) worker?.postMessage({ type: 'cancel', id });
                }
            }, 250);
            perf.record('scene-enter', 0, { scene, pc: hint.pc });
        }
        let pending = false;
        for (const path of hint.paths || []) pending = request(getFile(path), !!hint.urgent) || pending;
        if (hint.urgent) {
            if (pending && waitingAt === undefined) { waitingAt = performance.now(); transitionAt ??= waitingAt; }
            if (!pending && waitingAt !== undefined) { perf.record('dependency-wait', performance.now() - waitingAt, { scene: hint.scene }); waitingAt = undefined; }
            globalThis.siglusResourcesPending = pending;
        }
        return hint.urgent && pending;
    };
    globalThis.siglusTakeDecodedImage = path => {
        if (!globalThis.siglusAllowDecodedImages) return undefined;
        const file = getFile(path), album = file && decoded.get(file.path);
        if (!album) return undefined;
        decoded.delete(file.path); decodedBytes -= album.byteLength;
        return album;
    };
    globalThis.siglusNextWarmImage = () => {
        if (!globalThis.siglusAllowTextureWarmup || document.hidden || globalThis.siglusResourcesPending) return undefined;
        while (warmQueue.length) { const path = warmQueue.shift(); if (decoded.has(path)) return warmPaths.get(path) || path; }
    };
    document.addEventListener('visibilitychange', () => { if (document.hidden) cancelSpeculation(); else schedule(); });
    window.addEventListener('pagehide', () => { cancelSpeculation(); worker?.terminate(); }, { once: true });
    return {
        async configure(meta, limit) {
            game = meta.game_id || meta.save_space; version = meta.content_version;
            if (!version || !game) return;
            const result = await rpc({ type: 'configure', game, version, limit });
            diskAvailable = !!result.stats?.available;
        },
        async startup(list) {
            // Only boot-critical files; no scene families or full-game download before first paint.
            for (const file of list) {
                if (file.size <= 0 || file.size > READ_LIMIT || file.packed > READ_LIMIT) continue;
                await load(file);
            }
        },
        async configureReferences(references) {
            await this.startup((references.boot || []).map(getFile).filter(Boolean));
            configPaths.push(...(references.images || []));
            for (const path of configPaths) { const file = getFile(path); if (file) configFiles.add(file.path); }
        },
        request,
        async clear() {
            epoch++; changing = true; clearTimeout(sceneTimer); job?.abort(); cancelSpeculation();
            // Wait for readers before clearing, so late cache writes cannot resurrect resources.
            await Promise.all([...requests.values()]);
            await rpc({ type: 'clear' });
            decoded.clear(); decodedBytes = 0; decodeFailed.clear(); failed.clear(); changing = false;
        },
        presented() {
            // Configured message UI is useful soon, but never delays first paint.
            for (let i = 0; i < 2 && queued.length < 6 && configPaths.length; i++) request(getFile(configPaths.shift()));
            if (transitionAt !== undefined && !globalThis.siglusResourcesPending) {
                perf.record('scene-transition', performance.now() - transitionAt, { scene }); transitionAt = undefined;
            }
        },
        stats: () => rpc({ type: 'stats' }),
        cancel: () => { job?.abort(); for (const [id, entry] of inFlight) if (entry.diskOnly) worker?.postMessage({ type: 'cancel', id }); },
        async cacheAll(list, onProgress) {
            if (job) return;
            if (!diskAvailable) throw Error('浏览器持久缓存不可用');
            job = new AbortController();
            const unique = [...new Map(list.map(file => [file.path, file])).values()].filter(file => file.size > 0);
            const total = unique.reduce((sum, file) => sum + file.size, 0);
            let done = 0;
            try {
                const estimate = await navigator.storage?.estimate?.();
                const existing = (await rpc({ type: 'stats' })).stats?.bytes || 0;
                if (estimate?.quota && Math.max(0, total - existing) > estimate.quota - (estimate.usage || 0)) throw Error('浏览器可用空间不足');
                // Explicit full download may raise the cap; normal playback keeps its bounded default.
                await rpc({ type: 'limit', limit: total + 16 * 1024 * 1024 });
                for (const file of unique) {
                    job.signal.throwIfAborted();
                    while (active || queued.length) { await Promise.all([...requests.values()]); job.signal.throwIfAborted(); }
                    const result = await load(file, { diskOnly: true });
                    job.signal.throwIfAborted();
                    if (result.error || !result.stored) throw Error(result.error || '浏览器缓存写入失败');
                    done += file.size; onProgress({ done, total, path: file.path });
                    // Yield to foreground interactions between files.
                    await new Promise(resolve => setTimeout(resolve, 0));
                }
            } finally { job = null; }
        },
        snapshot: () => ({ active, queued: queued.length, decodedBytes, decodedLimit: DECODE_LIMIT, diskAvailable, game, version }),
    };
}
