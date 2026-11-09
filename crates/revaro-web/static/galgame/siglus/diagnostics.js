// Opt-in, bounded local measurements. No game bytes, saves or telemetry leave the browser.
export function createDiagnostics() {
    const enabled = new URLSearchParams(location.search).has('diagnostics');
    const events = [], failures = [], gaps = [], stalls = [], samples = new Map();
    const started = performance.now();
    let firstFrame = false;
    let paintPending = false, scene;
    let renderer = {};
    const totals = {};
    const cache = { memoryHits: 0, persistentHits: 0, workerHits: 0, blockMemoryHits: 0, blockPersistentHits: 0, networkReads: 0, cacheWrites: 0 };
    let previous, stopped = false;
    function record(stage, ms, detail = {}) {
        if (!enabled || !Number.isFinite(ms) || ms < 0) return;
        const total = totals[stage] ||= { count: 0, ms: 0, maxMs: 0 };
        total.count++; total.ms += ms; total.maxMs = Math.max(total.maxMs, ms);
        const values = samples.get(stage) || [];
        values.push(ms);
        if (values.length > 4096) values.shift();
        samples.set(stage, values);
        if (stage === 'memory-read') cache.memoryHits++;
        else if (stage === 'persistent-hit') cache.persistentHits++;
        else if (stage === 'resource-ready' && detail.source === 'persistent') cache.workerHits++;
        else if (stage === 'resource-ready' && detail.source === 'block-memory') cache.blockMemoryHits++;
        else if (stage === 'resource-ready' && detail.source === 'block-persistent') cache.blockPersistentHits++;
        else if (stage === 'cache-write' || stage === 'persistent-write') cache.cacheWrites++;
        else if (stage === 'network-wait' || stage === 'sync-network-fallback' || stage === 'runtime-network-wait' || stage === 'network-request') cache.networkReads++;
        const event = { at: performance.now(), stage, ms, ...detail };
        if (/bypass|error|failure/.test(stage)) {
            failures.push(event);
            if (failures.length > 32) failures.shift();
        }
        events.push(event);
        if (events.length > 4096) events.shift();
    }
    const percentile = (values, fraction) => {
        const sorted = values.slice().sort((a, b) => a - b);
        return sorted.length ? sorted[Math.ceil(sorted.length * fraction) - 1] : 0;
    };
    function frame(now) {
        if (stopped) return;
        if (!document.hidden && previous !== undefined) {
            const gap = now - previous;
            gaps.push(gap);
            if (gap > 50) stalls.push(gap);
            if (gaps.length > 18000) gaps.shift();
            if (stalls.length > 2048) stalls.shift();
        }
        previous = document.hidden ? undefined : now;
        requestAnimationFrame(frame);
    }
    let observer, resources;
    if (enabled) {
        requestAnimationFrame(frame);
        try {
            observer = new PerformanceObserver(list => {
                for (const entry of list.getEntries()) record('long-task', entry.duration);
            });
            observer.observe({ type: 'longtask', buffered: true });
        } catch (_) { /* Firefox does not implement longtask entries. */ }
        try {
            resources = new PerformanceObserver(list => {
                for (const entry of list.getEntries()) {
                    const url = new URL(entry.name);
                    if (!url.pathname.includes('/galgame/') && !/\/(runtime\/[^/]+|archive|index)$/.test(url.pathname)) continue;
                    record('browser-resource', entry.duration, {
                        path: url.pathname, initiator: entry.initiatorType,
                        ttfbMs: Math.max(0, entry.responseStart - entry.requestStart),
                        transferMs: Math.max(0, entry.responseEnd - entry.responseStart),
                        transferBytes: entry.transferSize, decodedBytes: entry.decodedBodySize,
                        browserCache: entry.transferSize === 0 && entry.decodedBodySize > 0,
                    });
                }
            });
            resources.observe({ type: 'resource', buffered: true });
        } catch (_) { /* Resource Timing is optional. */ }
    }
    function presented() {
        if (!firstFrame) { firstFrame = true; record('first-frame', performance.now() - started); }
        if (!enabled || paintPending) return;
        paintPending = true;
        const submitted = performance.now(), pendingScene = scene;
        scene = undefined;
        // A following animation frame plus task is a compositor opportunity,
        // not proof of physical display scanout. Screenshots verify pixels in
        // the acceptance runner; GPU timer queries are reported separately.
        requestAnimationFrame(() => setTimeout(() => {
            paintPending = false;
            if (stopped || document.hidden) return;
            record('submit-to-compositor-opportunity', performance.now() - submitted);
            if (!totals['first-compositor-opportunity']) record('first-compositor-opportunity', performance.now() - started);
            if (pendingScene) record('scene-to-compositor-opportunity', performance.now() - pendingScene.startedAt, pendingScene);
        }, 0));
    }
    const snapshot = () => ({
        enabled, userAgent: navigator.userAgent, renderer,
        totals: Object.fromEntries(Object.entries(totals).map(([stage, total]) => {
            const values = samples.get(stage) || [];
            return [stage, { ...total, sampleCount: values.length, p50Ms: percentile(values, .5), p95Ms: percentile(values, .95) }];
        })), samples: Object.fromEntries(samples), events, failures, cache: { ...cache },
        frameSamples: gaps.length, stallSamples: stalls.length,
        p50FrameGapMs: percentile(gaps, .5), p95FrameGapMs: percentile(gaps, .95),
        p50StallMs: percentile(stalls, .5), p95StallMs: percentile(stalls, .95),
        longestStallMs: stalls.reduce((max, value) => Math.max(max, value), 0),
        maxFrameGapMs: gaps.reduce((max, value) => Math.max(max, value), 0),
        // Upload durations are CPU submission times; this does not claim GPU completion timing.
        textureTiming: 'CPU submission; optional GPU elapsed queries (unavailable/disjoint samples omitted)',
        presentationTiming: 'Next animation frame plus task; physical display scanout is not measured',
    });
    globalThis.siglusDiagnosticsEnabled = enabled;
    globalThis.siglusRecordTiming = record;
    globalThis.siglusSceneTiming = (name, startedAt) => {
        if (!enabled) return;
        scene = { scene: name, startedAt: Number.isFinite(startedAt) ? startedAt : performance.now() };
        record('scene-execution-start', 0, { scene: name });
    };
    globalThis.siglusDiagnostics = () => JSON.parse(JSON.stringify(snapshot()));
    globalThis.siglusExportDiagnostics = () => {
        const url = URL.createObjectURL(new Blob([JSON.stringify(snapshot(), null, 2)], { type: 'application/json' }));
        const link = document.createElement('a');
        link.href = url; link.download = 'siglus-performance.json'; link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
    };
    window.addEventListener('pagehide', () => { stopped = true; observer?.disconnect(); resources?.disconnect(); }, { once: true });
    return { enabled, record, presented, renderer(value) { renderer = { ...renderer, ...value }; } };
}

// Diagnostic only: asynchronous, bounded timer queries. Never waits for the
// GPU, flushes it, or changes upload data, formats, texture reuse or rendering.
export function installTextureDiagnostics(perf) {
    if (!perf.enabled) return;
    const original = HTMLCanvasElement.prototype.getContext;
    const seen = new WeakSet();
    const wrappedContext = function (...args) {
        const context = original.apply(this, args);
        if (!context || this.id !== 'siglus-canvas' || args[0] !== 'webgl2' || seen.has(context)) return context;
        seen.add(context);
        const gl = context;
        let ext;
        try { ext = gl.getExtension('EXT_disjoint_timer_query_webgl2'); } catch (_) { /* optional */ }
        perf.renderer({ uploadGpuTimer: !!ext });
        try {
            const info = gl.getExtension('WEBGL_debug_renderer_info');
            if (info) perf.renderer({ webglVendor: gl.getParameter(info.UNMASKED_VENDOR_WEBGL), webglRenderer: gl.getParameter(info.UNMASKED_RENDERER_WEBGL) });
        } catch (_) { /* Driver identification can be unavailable. */ }
        const pending = [];
        let polling = false;
        function poll() {
            polling = false;
            const now = performance.now();
            let disjoint = true;
            try { disjoint = gl.isContextLost() || gl.getParameter(ext.GPU_DISJOINT_EXT); } catch (_) { /* discard */ }
            for (let i = pending.length - 1; i >= 0; i--) {
                const item = pending[i];
                try {
                    const available = gl.getQueryParameter(item.query, gl.QUERY_RESULT_AVAILABLE);
                    if (!disjoint && available) perf.record('texture-upload-gpu', gl.getQueryParameter(item.query, gl.QUERY_RESULT) / 1e6, { method: item.method });
                    if (!disjoint && !available && now - item.at < 2000) continue;
                } catch (_) { /* Timing failure never affects rendering. */ }
                try { gl.deleteQuery(item.query); } catch (_) { /* context lost */ }
                pending.splice(i, 1);
            }
            if (pending.length) { polling = true; requestAnimationFrame(poll); }
        }
        for (const method of ['texImage2D', 'texSubImage2D', 'texImage3D', 'texSubImage3D']) {
            const upload = gl[method];
            if (!upload) continue;
            const wrapped = function (...values) {
                let query;
                try {
                    if (ext && pending.length < 8 && !gl.getQuery(ext.TIME_ELAPSED_EXT, gl.CURRENT_QUERY)) {
                        query = gl.createQuery();
                        if (query) gl.beginQuery(ext.TIME_ELAPSED_EXT, query);
                    }
                } catch (_) { query = undefined; }
                const at = performance.now();
                try { return upload.apply(this, values); }
                finally {
                    perf.record('texture-upload-cpu', performance.now() - at, { method });
                    if (query) {
                        try {
                            gl.endQuery(ext.TIME_ELAPSED_EXT);
                            pending.push({ query, method, at });
                            if (!polling) { polling = true; requestAnimationFrame(poll); }
                        } catch (_) { try { gl.deleteQuery(query); } catch (_) { /* optional */ } }
                    }
                }
            };
            try { gl[method] = wrapped; } catch (_) { /* A readonly context must keep rendering normally. */ }
        }
        return context;
    };
    try { HTMLCanvasElement.prototype.getContext = wrappedContext; } catch (_) { /* Diagnostic only. */ }
}
