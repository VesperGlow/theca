// Optional acceleration beside the synchronous VFS. Nothing here is awaited by
// startup, script execution, image decoding, or presentation.
export function createResourceLoader({ files, archiveUrl, cache, retain, perf, io }) {
    const flags = new URLSearchParams(location.search);
    const cacheEnabled = flags.get('cache') !== 'off';
    const prefetchEnabled = flags.get('prefetch') !== 'off';
    const workerEnabled = flags.get('worker') !== 'off' && (cacheEnabled || prefetchEnabled);
    const queue = new Map(), observed = new Map(), failures = new Set();
    const LIMIT = 24 * 1024 * 1024, MAX_FILE = 32 * 1024 * 1024;
    let worker, meta, current, timer, serial = 0, started = false, disabled = false;
    let busyUntil = 0, observedBytes = 0, scene, transitionAt;
    let startup = [];
    globalThis.siglusBackgroundHints = false;
    const key = path => String(path).replaceAll('\\', '/').split('/').filter(p => p && p !== '.').join('/').toLowerCase();
    const identity = file => JSON.stringify([file.path, file.runtime?.sha256, file.offset, file.packed, file.size, file.method, file.crc, file.content_version, file.etag]);
    const task = file => ({ url: new URL(file.url || archiveUrl, location.href).href, offset: file.offset,
        packed: file.packed, size: file.size, method: file.method, crc: file.crc,
        total: file.total, etag: file.etag, identity: identity(file), path: file.path,
        object: flags.get('tuning') !== 'off' ? file.runtime?.object : undefined });
    const eligible = file => file && file.size > 0 && file.packed > 0 && file.size <= MAX_FILE && file.packed <= MAX_FILE;
    function log(error, file) {
        console.warn('[Siglus resources] bypassing background cache; original VFS remains active', { path: file?.path, error: String(error) });
        perf.record('cache-bypass', 0, { path: file?.path, error: String(error) });
    }
    function disable(error) {
        disabled = true; globalThis.siglusBackgroundHints = false;
        clearTimeout(timer); timer = undefined;
        if (current) { clearTimeout(current.timeout); current = undefined; }
        worker?.terminate(); worker = undefined; queue.clear(); observed.clear(); observedBytes = 0;
        log(error);
    }
    function cancel(except) {
        io?.cancel(except);
        if (current?.file) worker?.postMessage({ type: 'cancel', id: current.id });
    }
    function pause(except) {
        busyUntil = performance.now() + 1000;
        cancel(except); schedule();
    }
    function schedule() {
        if (!started || disabled || timer || current || document.hidden || (!queue.size && !observed.size && !startup.length)) return;
        timer = setTimeout(() => { timer = undefined; pump(); }, Math.max(100, busyUntil - performance.now()));
    }
    function send(message, file) {
        const id = ++serial;
        current = { id, file, message, scene, timeout: setTimeout(() => disable(`Worker timeout (${message.type || 'read'})`), 8000) };
        try { worker.postMessage({ ...message, id }); } catch (error) { disable(error); }
    }
    function pump() {
        if (document.hidden || disabled || current) return;
        if (performance.now() < busyUntil) { schedule(); return; }
        // This optional plan contains version-matched, observed script reads.
        // Live VM hints already in the queue always keep precedence.
        while (startup.length && !queue.size) {
            const file = files.get(key(startup.shift()));
            if (!eligible(file) || cache.has(file.path) || failures.has(file.path) || queue.has(file.path)) continue;
            if (file.size > LIMIT) continue;
            queue.set(file.path, file);
        }
        if(io){
            for(const [path,file] of queue){
                queue.delete(path);if(cache.has(path)||failures.has(path))continue;
                current={file};
                const expectedScene=scene;
                io.prefetch(file).catch(error=>{
                    if(error?.name==='AbortError') { if(scene===expectedScene&&!cache.has(path))queue.set(path,file); }
                    else {failures.add(path);log(error,file);}
                })
                    .finally(()=>{current=undefined;busyUntil=Math.max(busyUntil,performance.now()+150);schedule();});
                return;
            }
            return;
        }
        if (!worker) {
            try {
                if (!globalThis.Worker) throw Error('Worker unavailable');
                worker = new Worker(new URL('./resource-worker.js', import.meta.url));
                worker.onerror = event => { event.preventDefault(); disable(event.message || 'Worker failed'); };
                worker.onmessage = ({ data }) => {
                    if (current?.id !== data.id) return;
                    const entry = current; clearTimeout(entry.timeout); current = undefined;
                    for (const timing of data.timings || []) perf.record(timing.stage, timing.ms, { path: entry.file?.path, ...timing });
                    if (data.cancelled) {
                        if (!entry.message.type || entry.message.type !== 'store') {
                            if (entry.file && entry.scene === scene && !cache.has(entry.file.path)) queue.set(entry.file.path, entry.file);
                        }
                    } else if (data.error) { if (entry.file) failures.add(entry.file.path); log(data.error, entry.file); }
                    else if (data.stored) perf.record('cache-write', 0, { path: entry.file?.path });
                    else if (data.bytes && entry.file) {
                        retain(entry.file, data.bytes);
                        perf.record('resource-ready', 0, { path: entry.file.path, source: data.source });
                    }
                    schedule();
                };
                send({ type: 'configure', game: meta.game_id || meta.save_space, version: meta.runtime_version || meta.content_version,
                    cacheEnabled, index: meta.entries }, undefined);
            } catch (error) { disable(error); }
            return;
        }
        // Follow script order, never neighbouring filenames. Keep only one job
        // in flight and leave a quiet interval between complete resources.
        for (const [path, file] of queue) {
            queue.delete(path);
            if (cache.has(path) || failures.has(path)) continue;
            send(task(file), file); busyUntil = performance.now() + 150; return;
        }
        const entry = observed.entries().next().value;
        if (entry) {
            const [path, value] = entry; observed.delete(path); observedBytes -= value.bytes.length;
            send({ ...task(value.file), type: 'store', bytes: value.bytes }, value.file);
        }
    }
    globalThis.siglusPrefetchResources = json => {
        try {
            if (!prefetchEnabled || !started || disabled) return false;
            const hint = JSON.parse(json);
            if (scene !== hint.scene) {
                if (scene !== undefined) startup = [];
                scene = hint.scene; queue.clear(); pause(); transitionAt = performance.now();
                perf.record('scene-enter', 0, { scene, pc: hint.pc });
            }
            let bytes = [...queue.values()].reduce((sum, file) => sum + file.size, 0);
            for (const path of hint.paths || []) {
                const file = files.get(key(path));
                if (!eligible(file) || cache.has(file.path) || failures.has(file.path) || queue.has(file.path) || current?.file === file) continue;
                if (queue.size >= 12 || bytes + file.size > LIMIT) break;
                queue.set(file.path, file); bytes += file.size;
            }
            schedule();
        } catch (error) { log(error); }
        // Compatibility with older bridges: a hint must NEVER suspend the VM.
        return false;
    };
    for (const type of ['pointerdown', 'keydown', 'wheel']) document.addEventListener(type, pause, { capture: true, passive: true });
    document.addEventListener('visibilitychange', () => { if (document.hidden) cancel(); else pause(); });
    window.addEventListener('pagehide', () => { io?.dispose(); clearTimeout(timer); worker?.terminate(); }, { once: true });
    return {
        configure(value) {
            meta = value;
            startup = flags.get('tuning') !== 'off' && prefetchEnabled && Array.isArray(value.startup_scene)
                ? value.startup_scene.slice(0, 64) : [];
        },
        foreground: pause,
        observed(file, bytes) {
            if (io || !workerEnabled || !cacheEnabled || disabled || !eligible(file) || observed.has(file.path)
                || bytes.length + observedBytes > LIMIT) return;
            observed.set(file.path, { file, bytes }); observedBytes += bytes.length; schedule();
        },
        presented() {
            if (!started && workerEnabled) {
                started = true; busyUntil = performance.now() + 1000;
                globalThis.siglusBackgroundHints = prefetchEnabled;
                // Never initialize storage/Worker in the call that submits the first frame.
                requestAnimationFrame(() => schedule());
            }
            if (transitionAt !== undefined) {
                perf.record('scene-transition', performance.now() - transitionAt, { scene }); transitionAt = undefined;
            }
        },
        snapshot: () => ({ started, disabled, cacheEnabled, prefetchEnabled, active: current?.file ? 1 : 0,
            queued: queue.size, observedBytes, queueLimit: LIMIT, game: meta?.game_id || meta?.save_space, version: meta?.content_version }),
    };
}
