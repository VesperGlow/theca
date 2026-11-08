// Opt-in, bounded local measurements. No game bytes, saves or telemetry leave the browser.
export function createDiagnostics() {
    const enabled = new URLSearchParams(location.search).has('diagnostics');
    const events = [], gaps = [], stalls = [];
    const started = performance.now();
    let firstFrame = false;
    const totals = {};
    let previous, stopped = false;
    function record(stage, ms, detail = {}) {
        if (!enabled) return;
        const total = totals[stage] ||= { count: 0, ms: 0, maxMs: 0 };
        total.count++; total.ms += ms; total.maxMs = Math.max(total.maxMs, ms);
        events.push({ at: performance.now(), stage, ms, ...detail });
        if (events.length > 4096) events.shift();
    }
    const percentile = values => {
        const sorted = values.slice().sort((a, b) => a - b);
        return sorted.length ? sorted[Math.ceil(sorted.length * .95) - 1] : 0;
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
    let observer;
    if (enabled) {
        requestAnimationFrame(frame);
        try {
            observer = new PerformanceObserver(list => {
                for (const entry of list.getEntries()) record('long-task', entry.duration);
            });
            observer.observe({ type: 'longtask', buffered: true });
        } catch (_) { /* Firefox does not implement longtask entries. */ }
    }
    function presented() {
        if (!firstFrame) { firstFrame = true; record('first-frame', performance.now() - started); }
    }
    const snapshot = () => ({
        enabled, userAgent: navigator.userAgent, totals, events,
        frameSamples: gaps.length, stallSamples: stalls.length,
        p95FrameGapMs: percentile(gaps), p95StallMs: percentile(stalls),
        maxFrameGapMs: gaps.reduce((max, value) => Math.max(max, value), 0),
        // Upload durations are CPU submission times; this does not claim GPU completion timing.
        textureTiming: 'CPU submission',
    });
    globalThis.siglusRecordTiming = record;
    globalThis.siglusDiagnostics = () => JSON.parse(JSON.stringify(snapshot()));
    globalThis.siglusExportDiagnostics = () => {
        const url = URL.createObjectURL(new Blob([JSON.stringify(snapshot(), null, 2)], { type: 'application/json' }));
        const link = document.createElement('a');
        link.href = url; link.download = 'siglus-performance.json'; link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
    };
    window.addEventListener('pagehide', () => { stopped = true; observer?.disconnect(); }, { once: true });
    return { enabled, record, presented };
}
