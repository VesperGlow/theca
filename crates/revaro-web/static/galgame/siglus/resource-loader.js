// Optional acceleration beside the synchronous VFS. Nothing here is awaited by
// startup, script execution, image decoding, or presentation.
export function createResourceLoader({ files, archiveUrl, cache, retain, perf, io }) {
    const flags = new URLSearchParams(location.search);
    const cacheEnabled = flags.get('cache') !== 'off';
    const prefetchEnabled = flags.get('prefetch') !== 'off';
    const workerEnabled = flags.get('worker') !== 'off' && (cacheEnabled || prefetchEnabled);
    const highQueue = new Map(), lowQueue = new Map(), observed = new Map(), failures = new Set();
    const activeTasks = new Map();
    const CONCURRENCY = 6;
    const LIMIT = 128 * 1024 * 1024, MAX_FILE = 48 * 1024 * 1024;
    let worker, meta, timer, serial = 0, started = false, disabled = false;
    let observedBytes = 0, scene, transitionAt;
    let startup = [];
    globalThis.siglusBackgroundHints = false;

    const key = path => String(path).replaceAll('\\', '/').split('/').filter(p => p && p !== '.').join('/').toLowerCase();
    const identity = file => JSON.stringify([file.path, file.runtime?.sha256, file.offset, file.packed, file.size, file.method, file.crc, file.content_version, file.etag]);
    const task = (file, priority = 'low') => ({ url: new URL(file.url || archiveUrl, location.href).href, offset: file.offset,
        packed: file.packed, size: file.size, method: file.method, crc: file.crc,
        total: file.total, etag: file.etag, identity: identity(file), path: file.path, priority,
        object: flags.get('tuning') !== 'off' ? file.runtime?.object : undefined });
    const eligible = file => file && file.size > 0 && file.packed > 0 && file.size <= MAX_FILE && file.packed <= MAX_FILE;

    function isTaskActive(path) {
        for (const entry of activeTasks.values()) {
            if (entry.file?.path === path) return true;
        }
        return false;
    }

    function log(error, file) {
        console.warn('[Siglus resources] bypassing background cache; original VFS remains active', { path: file?.path, error: String(error) });
        perf.record('cache-bypass', 0, { path: file?.path, error: String(error) });
    }

    function disable(error) {
        disabled = true; globalThis.siglusBackgroundHints = false;
        clearTimeout(timer); timer = undefined;
        for (const entry of activeTasks.values()) clearTimeout(entry.timeout);
        activeTasks.clear();
        worker?.terminate(); worker = undefined;
        highQueue.clear(); lowQueue.clear(); observed.clear(); observedBytes = 0;
        log(error);
    }

    function schedule() {
        if (!started || disabled || document.hidden) return;
        if (timer) return;
        timer = setTimeout(() => { timer = undefined; pump(); }, 0);
    }

    function send(message, file, priority = 'low') {
        const id = ++serial;
        const entry = { id, file, message, priority, scene, timeout: setTimeout(() => {
            activeTasks.delete(id);
            if (entry.file) failures.add(entry.file.path);
            log(`Worker timeout (${message.type || 'read'})`, entry.file);
            schedule();
        }, 15000) };
        activeTasks.set(id, entry);
        try { worker.postMessage({ ...message, id, priority }); } catch (error) { disable(error); }
    }

    function pump() {
        if (document.hidden || disabled) return;

        // Populate high queue with startup items if space allows
        while (startup.length && highQueue.size < 16) {
            const file = files.get(key(startup.shift()));
            if (!eligible(file) || cache.has(file.path) || failures.has(file.path) || highQueue.has(file.path) || isTaskActive(file.path)) continue;
            highQueue.set(file.path, file);
        }

        if (io) {
            while (activeTasks.size < CONCURRENCY) {
                let file, priority;
                if (highQueue.size > 0) {
                    const entry = highQueue.entries().next().value;
                    highQueue.delete(entry[0]);
                    file = entry[1];
                    priority = 'high';
                } else if (lowQueue.size > 0) {
                    const entry = lowQueue.entries().next().value;
                    lowQueue.delete(entry[0]);
                    file = entry[1];
                    priority = 'low';
                } else break;

                if (cache.has(file.path) || failures.has(file.path) || isTaskActive(file.path)) continue;
                const id = ++serial;
                const expectedScene = scene;
                activeTasks.set(id, { id, file, priority });
                const action = priority === 'high' ? io.read(file) : io.prefetch(file);
                action.catch(error => {
                    if (error?.name === 'AbortError') {
                        if (scene === expectedScene && !cache.has(file.path)) lowQueue.set(file.path, file);
                    } else {
                        failures.add(file.path);
                        log(error, file);
                    }
                }).finally(() => {
                    activeTasks.delete(id);
                    schedule();
                });
            }
            return;
        }

        if (!worker) {
            try {
                if (!globalThis.Worker) throw Error('Worker unavailable');
                worker = new Worker(new URL('./resource-worker.js', import.meta.url));
                worker.onerror = event => { event.preventDefault(); disable(event.message || 'Worker failed'); };
                worker.onmessage = ({ data }) => {
                    const entry = activeTasks.get(data.id);
                    if (!entry) return;
                    clearTimeout(entry.timeout);
                    activeTasks.delete(data.id);
                    for (const timing of data.timings || []) perf.record(timing.stage, timing.ms, { path: entry.file?.path, ...timing });
                    if (data.cancelled) {
                        if (!entry.message.type || entry.message.type !== 'store') {
                            if (entry.file && entry.scene === scene && !cache.has(entry.file.path)) lowQueue.set(entry.file.path, entry.file);
                        }
                    } else if (data.error) {
                        if (entry.file) failures.add(entry.file.path);
                        log(data.error, entry.file);
                    } else if (data.stored) {
                        perf.record('cache-write', 0, { path: entry.file?.path });
                    } else if (data.bytes && entry.file) {
                        retain(entry.file, data.bytes);
                        perf.record('resource-ready', 0, { path: entry.file.path, source: data.source });
                    }
                    schedule();
                };
                send({ type: 'configure', game: meta?.game_id || meta?.save_space, version: meta?.runtime_version || meta?.content_version,
                    cacheEnabled, index: meta?.entries }, undefined, 'high');
            } catch (error) { disable(error); }
            return;
        }

        while (activeTasks.size < CONCURRENCY) {
            let file, priority;
            if (highQueue.size > 0) {
                const entry = highQueue.entries().next().value;
                highQueue.delete(entry[0]);
                file = entry[1];
                priority = 'high';
            } else if (lowQueue.size > 0) {
                const entry = lowQueue.entries().next().value;
                lowQueue.delete(entry[0]);
                file = entry[1];
                priority = 'low';
            } else if (observed.size > 0) {
                const entry = observed.entries().next().value;
                observed.delete(entry[0]);
                observedBytes -= entry[1].bytes.length;
                send({ ...task(entry[1].file, 'low'), type: 'store', bytes: entry[1].bytes }, entry[1].file, 'low');
                continue;
            } else {
                break;
            }

            if (cache.has(file.path) || failures.has(file.path) || isTaskActive(file.path)) continue;
            send(task(file, priority), file, priority);
        }
    }

    globalThis.siglusPrefetchResources = json => {
        try {
            if (!prefetchEnabled || !started || disabled) return false;
            const hint = JSON.parse(json);
            if (scene !== hint.scene) {
                scene = hint.scene;
                transitionAt = performance.now();
                perf.record('scene-enter', 0, { scene, pc: hint.pc });
            }
            let bytes = [...lowQueue.values()].reduce((sum, file) => sum + file.size, 0);
            for (const path of hint.paths || []) {
                const file = files.get(key(path));
                if (!eligible(file) || cache.has(file.path) || failures.has(file.path) || highQueue.has(file.path) || lowQueue.has(file.path) || isTaskActive(file.path)) continue;
                if (lowQueue.size >= 48 || bytes + file.size > LIMIT) break;
                lowQueue.set(file.path, file);
                bytes += file.size;
            }
            schedule();
        } catch (error) { log(error); }
        // Compatibility with older bridges: a hint must NEVER suspend the VM.
        return false;
    };

    document.addEventListener('visibilitychange', () => { if (!document.hidden) schedule(); });
    window.addEventListener('pagehide', () => { io?.dispose(); clearTimeout(timer); worker?.terminate(); }, { once: true });

    return {
        configure(value) {
            meta = value;
            startup = flags.get('tuning') !== 'off' && prefetchEnabled && Array.isArray(value.startup_scene)
                ? value.startup_scene.slice(0, 64) : [];
        },
        foreground(file) {
            if (!file) { schedule(); return; }
            if (lowQueue.has(file.path)) {
                lowQueue.delete(file.path);
                highQueue.set(file.path, file);
            } else if (!cache.has(file.path) && !highQueue.has(file.path) && !isTaskActive(file.path) && eligible(file)) {
                highQueue.set(file.path, file);
            }
            schedule();
        },
        observed(file, bytes) {
            if (io || !workerEnabled || !cacheEnabled || disabled || !eligible(file) || observed.has(file.path)
                || bytes.length + observedBytes > LIMIT) return;
            observed.set(file.path, { file, bytes }); observedBytes += bytes.length; schedule();
        },
        presented() {
            if (!started && workerEnabled) {
                started = true;
                globalThis.siglusBackgroundHints = prefetchEnabled;
                schedule();
            }
            if (transitionAt !== undefined) {
                perf.record('scene-transition', performance.now() - transitionAt, { scene });
                transitionAt = undefined;
            }
        },
        snapshot: () => ({ started, disabled, cacheEnabled, prefetchEnabled, active: activeTasks.size,
            queued: highQueue.size + lowQueue.size, observedBytes, queueLimit: LIMIT, game: meta?.game_id || meta?.save_space, version: meta?.content_version }),
    };
}
