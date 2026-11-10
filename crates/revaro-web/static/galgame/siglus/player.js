import { selectRenderer } from './renderer.js';
import { createPresentation } from '../upscale/presentation.js';
import { createDiagnostics, installTextureDiagnostics } from './diagnostics.js';
import { createResourceLoader } from './resource-loader.js';
import { createResourceIO } from './resource-io.js';
import { SuperResolution } from '../upscale/sr.js';

const error = document.getElementById('error');
const canvas = document.getElementById('siglus-canvas');
const loading = document.getElementById('loading');
const audioHint = document.getElementById('audio-hint');
const gameBase = location.pathname.replace(/\/$/, '');
const archiveUrl = `${gameBase}/archive`;
const files = new Map();
const overlay = new Map();
const children = new Map();
const cache = new Map();
const startupPins = new Set();
const cacheLimit = 384 * 1024 * 1024;
let cacheBytes = 0;
const perf = createDiagnostics();
installTextureDiagnostics(perf);
const phase = (stage, start, detail = {}) => perf.record(stage, performance.now() - start, detail);
const startupAt = performance.now();
let loader, io;
const asyncVfs = new URLSearchParams(location.search).get('async') === 'on' && typeof WebAssembly.Suspending === 'function' && typeof WebAssembly.promising === 'function';
const tuning = new URLSearchParams(location.search).get('tuning') !== 'off';
globalThis.siglusAsyncVfs = asyncVfs;
if (perf.enabled) {
    const render = SuperResolution.prototype.render;
    SuperResolution.prototype.render = function (...args) {
        const started = performance.now();
        try { return render.apply(this, args); }
        finally { phase('upscale-render', started, { gpuMs: this.gpuMs || 0 }); }
    };
}
let storageStarted=false;
function presented(){
    perf.presented();loader?.presented();
    if(!storageStarted&&asyncVfs&&io){storageStarted=true;setTimeout(()=>void io.start(meta),1000);}
}
// One current voice archive, independent of the small-resource LRU. Total
// retained resource bytes stay bounded by 64 MiB + 64 MiB.
let voicePack;
const voicePackLimit = 64 * 1024 * 1024;
let meta;
let db;
let profile;
let cloudSaves;
let failed = false;
let engineError = '';
// Browsers suspend automatically created audio contexts until the first gesture.
// Resume them on the game canvas; no separate launch button is needed.
const audioContexts = new Set();
let disposedAudioContexts = 0;
const NativeAudioContext = globalThis.AudioContext || globalThis.webkitAudioContext;
if (NativeAudioContext) {
    const TrackedAudioContext = new Proxy(NativeAudioContext, {
        construct(Target, args) {
            const context = Reflect.construct(Target, args);
            // CPAL can retire probe streams with resume/close promises still
            // pending. Closing twice and resuming a retired stream must not
            // become unhandled rejections on stricter WebAudio implementations.
            const nativeClose = context.close.bind(context);
            let closing;
            const onStateChange = () => {
                if (context.state === 'closed') {
                    audioContexts.delete(context);
                    context.removeEventListener('statechange', onStateChange);
                }
                updateAudioHint();
            };
            context.close = () => {
                if (closing) return closing;
                disposedAudioContexts++;
                if (context.state === 'closed') {
                    audioContexts.delete(context);
                    context.removeEventListener('statechange', onStateChange);
                    updateAudioHint();
                    return Promise.resolve();
                }
                closing = nativeClose().then(() => {
                    audioContexts.delete(context);
                    context.removeEventListener('statechange', onStateChange);
                    updateAudioHint();
                }).catch(reason => {
                    if (context.state === 'closed') {
                        audioContexts.delete(context);
                        context.removeEventListener('statechange', onStateChange);
                        updateAudioHint();
                    }
                    if (context.state === 'closed' && isClosedAudioError(reason)) return;
                    throw reason;
                });
                return closing;
            };
            for (const method of ['resume', 'suspend']) {
                const original = context[method].bind(context);
                context[method] = () => {
                    if (closing || context.state === 'closed') return Promise.resolve();
                    return original().catch(reason => {
                        if ((closing || context.state === 'closed') && isClosedAudioError(reason)) return;
                        throw reason;
                    });
                };
            }
            audioContexts.add(context);
            context.addEventListener('statechange', onStateChange);
            updateAudioHint();
            return context;
        },
    });
    if (globalThis.AudioContext) globalThis.AudioContext = TrackedAudioContext;
    else globalThis.webkitAudioContext = TrackedAudioContext;
}
function updateAudioHint() {
    audioHint.hidden = failed || !Array.from(audioContexts).some(context => context.state === 'suspended');
}
function resumeAudio() {
    for (const context of audioContexts) {
        if (context.state === 'closed') audioContexts.delete(context);
        else if (context.state === 'suspended') context.resume().catch(() => {});
    }
}
function startSoftwareCanvas() {
    const context = canvas.getContext('2d', { alpha: false });
    if (!context) throw Error('无法创建 Canvas2D 软件画布。');
    let image, paintedBytes, paintedRevision;
    const backing = document.createElement('canvas');
    const backingContext = backing.getContext('2d');
    const paint = () => {
        const bytes = globalThis.__siglusSoftwareFrame;
        const size = globalThis.__siglusSoftwareSize;
        if (bytes && size?.length === 2) {
            const width = Number(size[0]), height = Number(size[1]);
            const revision = globalThis.__siglusSoftwareFrameRevision;
            if (bytes !== paintedBytes || revision !== paintedRevision) {
                if (!image || image.data.buffer !== bytes.buffer || image.data.byteOffset !== bytes.byteOffset
                    || image.width !== width || image.height !== height) {
                    image = new ImageData(new Uint8ClampedArray(bytes.buffer, bytes.byteOffset, bytes.byteLength), width, height);
                }
                if (canvas.width !== width) canvas.width = width;
                if (canvas.height !== height) canvas.height = height;
                if (backing.width !== width) backing.width = width;
                if (backing.height !== height) backing.height = height;
                // Preserve the existing alpha composition for fades before
                // the shared final-output pipeline sees the opaque picture.
                backingContext.putImageData(image, 0, 0);
                context.drawImage(backing, 0, 0);
                window.LuneriPicture.present(); presented();
                paintedBytes = bytes; paintedRevision = revision;
            }
        }
        requestAnimationFrame(paint);
    };
    requestAnimationFrame(paint);
}
for (const type of ['pointerdown', 'keydown']) document.addEventListener(type, resumeAudio, { capture: true });
const reads = [];
window.siglusProbe = { reads, voiceReads: [], overlayReads: [], saveWrites: [], phase: 'loading', diagnostics: perf };

globalThis.siglusAsyncFailure = reason => fail(reason);
function fail(reason) {
    // A Rust panic logs its cause before aborting with a generic WASM trap.
    // Keep that cause visible instead of replacing it with "unreachable".
    if (failed && /^(?:RuntimeError: )?unreachable$/i.test(reason?.message || String(reason))) return;
    originalConsoleError('[Siglus player] foreground load/render failed', reason);
    failed = true;
    loading.hidden = true;
    audioHint.hidden = true;
    error.hidden = false;
    error.textContent = `游戏启动失败\n${reason?.message || String(reason)}`;
    window.siglusProbe.phase = 'failed';
}

// Host initialization happens asynchronously inside the WASM event loop and
// reports failures through console.error instead of rejecting its start call.
const originalConsoleError = console.error.bind(console);
console.error = (...args) => {
    originalConsoleError(...args);
    const message = args.map(String).join(' ');
    if (/host init:|renderer init:|create wasm window:|siglus wasm step failed:|panicked at|RuntimeError:/i.test(message)) {
        engineError = message;
        fail(message);
    }
};
function isClosedAudioError(reason) {
    const message = reason?.message || String(reason);
    return /^(?:AudioContext is closed\.?|AudioContext closed before a pending resume\(\) could complete\.?|Cannot (?:close|resume|suspend) a closed AudioContext\.?)$/i.test(message);
}
function reportBrowserError(event, reason) {
    // A retired CPAL probe can report its disposal after another stream is
    // already playing. That lifecycle notification does not stop the VM.
    // Actual host/panic/import failures still go through fail unconditionally.
    if (isClosedAudioError(reason) && disposedAudioContexts > 0
        && Array.from(audioContexts).some(context => context.state !== 'closed')) {
        event.preventDefault();
        console.warn('Ignored a retired audio context notification:', reason?.message || reason);
        return;
    }
    fail(reason);
}
window.addEventListener('error', event => reportBrowserError(event, event.error || event.message));
window.addEventListener('unhandledrejection', event => reportBrowserError(event, event.reason));

function norm(path) {
    path = String(path).replaceAll('\\', '/');
    if (path.split('/').includes('..') || path.includes('\0')) throw Error('Invalid game path');
    return path.split('/').filter(part => part && part !== '.').join('/').toLowerCase();
}
function indexChildren(path) {
    let dir = '';
    for (const part of path.split('/')) {
        if (!children.has(dir)) children.set(dir, new Set());
        children.get(dir).add(part);
        dir = dir ? `${dir}/${part}` : part;
    }
}
function index(path, value) {
    const key = norm(path);
    files.set(key, value);
    indexChildren(key);
}
const crcTable = Uint32Array.from({ length: 256 }, (_, value) => {
    for (let i = 0; i < 8; i++) value = (value >>> 1) ^ ((value & 1) ? 0xedb88320 : 0);
    return value >>> 0;
});
function crc32(bytes) {
    let crc = -1;
    for (let i = 0; i < bytes.length; i++) crc = (crc >>> 8) ^ crcTable[(crc ^ bytes[i]) & 255];
    return (crc ^ -1) >>> 0;
}
function record(list, value) {
    if (list.length === 128) list.shift();
    list.push(value);
}
function cacheResource(file, data) {
    if (data.length > cacheLimit || cache.has(file.path)) return;
    while (cacheBytes + data.length > cacheLimit && cache.size) {
        const oldest = Array.from(cache.keys()).find(key => !startupPins.has(key));
        if (oldest === undefined) return;
        cacheBytes -= cache.get(oldest).length;
        cache.delete(oldest);
    }
    cache.set(file.path, data);
    cacheBytes += data.length;
}
function read(path, retain = true) {
    const key = norm(path);
    if (overlay.has(key)) {
        record(siglusProbe.overlayReads, key);
        return overlay.get(key);
    }
    let file = files.get(key);
    if (!file) throw Error(`Missing game resource: ${path}`);
    if (!tuning) loader?.foreground();
    if (file.direct) {
        if (!file.packed) return new Uint8Array();
        const cached = cache.get(file.path);
        if (cached) {
            cache.delete(file.path); cache.set(file.path, cached);
            perf.record('memory-read', 0, { path: file.path, bytes: cached.length, source: 'runtime' });
            return cached;
        }
        if (tuning) { if (!asyncVfs) io?.cancelRead(file); loader?.foreground(file); }
        const started = performance.now();
        try {
            const direct = new XMLHttpRequest();
            direct.open('GET', file.url, false);
            if (file.runtime?.object) direct.setRequestHeader('If-Match', `"${file.runtime.object}"`);
            direct.setRequestHeader('Range', `bytes=${file.offset}-${file.offset + file.packed - 1}`);
            direct.overrideMimeType('text/plain; charset=x-user-defined');
            const networkStarted = performance.now();
            direct.send();
            perf.record('runtime-network-wait', performance.now() - networkStarted, { path: file.path, bytes: file.packed });
            if (direct.status !== 206) throw Error(`Runtime resource read failed (${direct.status}): ${path}`);
            const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(direct.getResponseHeader('Content-Range') || '');
            if (!range || Number(range[1]) !== file.offset || Number(range[2]) !== file.offset + file.packed - 1
                || Number(range[3]) !== file.total
                || (file.runtime?.object && direct.getResponseHeader('ETag') !== `"${file.runtime.object}"`))
                throw Error(`Invalid runtime Content-Range: ${path}`);
            const copyStarted = performance.now();
            const text = direct.responseText, data = new Uint8Array(text.length);
            for (let i = 0; i < text.length; i++) data[i] = text.charCodeAt(i) & 255;
            perf.record('runtime-byte-copy', performance.now() - copyStarted, { path: file.path, bytes: data.length });
            if (data.length !== file.packed) throw Error(`Runtime resource size mismatch: ${path}`);
            const crc = file.crc == null ? null : crc32(data);
            if (crc != null && crc !== file.crc) throw Error(`Runtime resource CRC mismatch: ${path}`);
            phase('runtime-resource-read', started, { path: file.path, bytes: data.length });
            cacheResource(file, data);
            record(reads, { path, source: file.path, bytes: data.length, status: direct.status, sourceType: 'runtime' });
            loader?.observed(file, data);
            return data;
        } catch (error) {
            console.error('[Siglus VFS] runtime resource failed', { path, error, fallback: !!file.fallback });
            perf.record('runtime-resource-bypass', 0, { path: file.path, error: String(error) });
            if (file.fallback) { file = file.fallback; files.set(key, file); }
            else throw error;
        }
    }
    if (voicePack?.path === file.path && voicePack.source === file) return voicePack.bytes;
    if (cache.has(file.path)) {
        const hit = cache.get(file.path);
        cache.delete(file.path);
        cache.set(file.path, hit);
        perf.record('memory-read', 0, { path: file.path, bytes: hit.length });
        return hit;
    }
    if (!file.packed) return new Uint8Array();
    if (tuning) { if (!asyncVfs) io?.cancelRead(file); loader?.foreground(file); }
    if (![file.offset, file.packed, file.size].every(Number.isSafeInteger)
        || file.offset < 0 || file.packed < 0 || file.size < 0
        || file.packed > 512 * 1024 * 1024 || file.size > 512 * 1024 * 1024) {
        throw Error(`Invalid or oversized ZIP resource: ${path}`);
    }
    let started = performance.now();
    const xhr = new XMLHttpRequest();
    xhr.open('GET', file.url || archiveUrl, false);
    if (file.etag) xhr.setRequestHeader('If-Match', file.etag);
    xhr.setRequestHeader('Range', `bytes=${file.offset}-${file.offset + file.packed - 1}`);
    xhr.overrideMimeType('text/plain; charset=x-user-defined');
    xhr.send();
    if (xhr.status !== 206) throw Error(`Range read failed (${xhr.status}): ${path}`);
    phase('sync-network-fallback', started, { path: file.path, bytes: file.packed });
    const range = /^bytes (\d+)-(\d+)\/(\d+)$/.exec(xhr.getResponseHeader('Content-Range') || '');
    if (!range || Number(range[1]) !== file.offset || Number(range[2]) !== file.offset + file.packed - 1
        || !Number.isSafeInteger(Number(range[3])) || Number(range[3]) <= Number(range[2])
        || (file.total != null && Number(range[3]) !== file.total)
        || (file.etag && xhr.getResponseHeader('ETag') !== file.etag)) throw Error(`Invalid resource Content-Range: ${path}`);
    started = performance.now();
    const text = xhr.responseText;
    const packed = new Uint8Array(text.length);
    for (let i = 0; i < text.length; i++) packed[i] = text.charCodeAt(i) & 255;
    if (packed.length !== file.packed) throw Error(`Truncated resource: ${path}`);
    phase('sync-byte-copy', started, { path: file.path });
    started = performance.now();
    const data = file.method === 0 ? packed : fflate.inflateSync(packed, { out: new Uint8Array(file.size) });
    phase('zip-inflate-main', started, { path: file.path });
    if (data.length !== file.size || (file.crc != null && crc32(data) !== file.crc)) throw Error(`Resource size/CRC mismatch: ${path}`);
    cacheResource(file, data);
    if (/(^|\/)font[^/]*\.(?:otf|ttf|ttc)$/i.test(file.path) && cache.has(file.path)) startupPins.add(file.path);
    record(reads, { path, source: file.path, bytes: packed.length, status: xhr.status });
    loader?.observed(file, data);
    return data;
}
globalThis.siglusReadOvkEntry = (path, number) => {
    const key = norm(path), file = files.get(key);
    const identity = file?.path || key;
    const source = overlay.get(key) || file;
    let pack = voicePack?.path === identity && voicePack.source === source ? voicePack : null;
    if (!pack?.entries) {
        const bytes = pack?.bytes || read(path, false);
        const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
        if (bytes.length < 4) throw Error('OVK header truncated');
        const count = view.getUint32(0, true);
        if (!count || count > Math.floor((bytes.length - 4) / 16)) throw Error('OVK entry table truncated');
        const entries = new Map();
        for (let i = 0; i < count; i++) {
            const at = 4 + i * 16, size = view.getUint32(at, true);
            const offset = view.getUint32(at + 4, true), no = view.getUint32(at + 8, true);
            if (size && offset + size > bytes.length) throw Error('OVK entry out of range');
            if (!entries.has(no)) entries.set(no, { offset, size });
        }
        pack = { path: identity, source, bytes, entries };
        voicePack = bytes.length <= voicePackLimit ? pack : undefined;
    }
    const entry = pack.entries.get(number);
    if (!entry?.size) throw Error(`OVK voice not found: ${number}`);
    record(siglusProbe.voiceReads, { path, number, bytes: entry.size });
    return pack.bytes.subarray(entry.offset, entry.offset + entry.size);
};
globalThis.siglusFileExists = path => overlay.has(norm(path)) || files.has(norm(path));
globalThis.siglusKnownFileCount = () => files.size + overlay.size;
globalThis.siglusListDir = path => Array.from(children.get(norm(path)) || []);
globalThis.siglusReadFileAsync = async path => {
    const key=norm(path);
    if(overlay.has(key))return overlay.get(key);
    const file=files.get(key);
    if(!file)throw Error(`Missing game resource: ${path}`);
    loader?.foreground(file);
    try{return await io.read(file);}
    catch(error){originalConsoleError('[Siglus VFS] async read failed',{path,error});throw error;}
};
if(asyncVfs)globalThis.siglusReadOvkEntry=undefined;
globalThis.siglusReadFile = path => {
    try { return read(path); }
    catch (error) { originalConsoleError('[Siglus VFS] resource read failed', { path, error }); throw error; }
};
globalThis.gameFsWrite = (path, bytes) => {
    if (cloudSaves && !cloudSaves.isCurrent()) return;
    const key = norm(path), value = new Uint8Array(bytes);
    overlay.set(key, value);
    indexChildren(key);
    const transaction = db.transaction('files', 'readwrite');
    transaction.objectStore('files').put(value, key);
    transaction.oncomplete = () => record(siglusProbe.saveWrites, { path: key, size: value.length });
    transaction.onerror = () => fail('无法保存浏览器存档，请检查浏览器存储空间。');
    if (cloudSaves) cloudSaves.queueWrite(key, value);
};
globalThis.gameFsRemove = path => {
    if (cloudSaves && !cloudSaves.isCurrent()) return;
    const key = norm(path);
    overlay.delete(key);
    // Keep the IndexedDB copy until the server acknowledges the delete; a
    // failed request must never turn a local save into data loss.
    if (cloudSaves) cloudSaves.queueDelete(key);
    else db.transaction('files', 'readwrite').objectStore('files').delete(key);
};
function openDb() {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open(`${meta.save_space}-v2-${profile}`, 1);
        request.onupgradeneeded = () => request.result.createObjectStore('files');
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            request.result.onversionchange = () => request.result.close();
            resolve(request.result);
        };
    });
}
async function loadIndex() {
    const response=await fetch(`${gameBase}/index`,{cache:'no-store',signal:AbortSignal.timeout(30000)});
    if(!response.ok)throw Error(`无法读取游戏目录（HTTP ${response.status}）`);
    return response.json();
}
async function start() {
    try {
        siglusProbe.renderer = await selectRenderer();
        perf.renderer(siglusProbe.renderer);
        globalThis.siglusRendererBackend = siglusProbe.renderer.backend;
        if (siglusProbe.renderer.backend === 'software') {
            const dpr = globalThis.devicePixelRatio || 1;
            canvas.width = Math.max(1, Math.round(canvas.clientWidth * dpr));
            canvas.height = Math.max(1, Math.round(canvas.clientHeight * dpr));
        }
        const indexAt = performance.now();
        meta = await loadIndex();
        phase('resource-index', indexAt);
        if(!meta.runtime_only && new URLSearchParams(location.search).get('runtime')==='off') {
            meta.entries=meta.entries.flatMap(f=>f.fallback?[f.fallback]:(f.direct?[]:[f]));
        }
        if (!meta.directory && meta.archive_size != null) for (const file of meta.entries) {
            if(!file.runtime)file.total=meta.archive_size;
            if(file.fallback)file.fallback.total=meta.archive_size;
        }
        window.LuneriPicture = createPresentation(canvas, meta.game_id || meta.save_space);
        globalThis.__revaroNativeOutput = true;
        globalThis.__revaroPresent = () => {
            if (siglusProbe.renderer.backend !== 'software') { window.LuneriPicture.present(); presented(); }
        };
        profile = norm(meta.entry) === 'scene.chs' ? 'chinese' : 'original';
        siglusProbe.profile = profile;
        for (const file of meta.entries) {
            if (!/^(savedata|save)\//i.test(file.path)) index(file.path, file);
        }
        if (profile === 'chinese') {
            for (const [from, to] of [['scene.chs', 'Scene.pck'], ['gameexe.chs', 'Gameexe.dat']]) {
                const file = files.get(norm(from));
                if (!file) throw Error(`Selected Chinese resource missing: ${from}`);
                index(to, file);
            }
            for (const file of meta.entries) {
                if (/^g00\/.*\.g01$/i.test(file.path)) index(file.path.slice(0, -1) + '0', file);
            }
        }
        io=createResourceIO({archiveUrl,perf,retain:cacheResource,lookup:file=>{
            const bytes=cache.get(file.path);
            if(bytes){cache.delete(file.path);cache.set(file.path,bytes);perf.record('memory-read',0,{path:file.path,bytes:bytes.length});}
            return bytes;
        }});
        loader = createResourceLoader({ files, archiveUrl, io:asyncVfs?io:undefined, cache: { has: path => cache.has(path) || voicePack?.path === path },
            retain: (file, bytes) => cacheResource(file, bytes), perf });
        loader.configure(meta);
        globalThis.siglusResourceState = () => ({ asyncVfs, tuning, ...loader.snapshot(), rawBytes: cacheBytes, rawLimit: cacheLimit });

        async function warmupCandidate(file) {
            if (!file || !file.packed || cache.has(file.path) || file.packed > 64 * 1024 * 1024) return;
            try {
                const headers = { Range: `bytes=${file.offset}-${file.offset + file.packed - 1}` };
                if (file.runtime?.object) headers['If-Match'] = `"${file.runtime.object}"`;
                else if (file.etag) headers['If-Match'] = file.etag;
                const resp = await fetch(file.url || archiveUrl, { headers, priority: 'high' });
                if (resp.status !== 206) return;
                const raw = new Uint8Array(await resp.arrayBuffer());
                const data = file.method === 0 ? raw : fflate.inflateSync(raw, { out: new Uint8Array(file.size) });
                cacheResource(file, data);
                if (/(^|\/)font[^/]*\.(?:otf|ttf|ttc)$/i.test(file.path)) startupPins.add(file.path);
                perf.record('startup-warm-ready', 0, { path: file.path, bytes: data.length });
            } catch (err) {
                console.warn('[Siglus warmup] failed', file.path, err?.message || err);
            }
        }
        function collectStartupWarmupFiles() {
            const list = [];
            const seen = new Set();
            const add = f => {
                if (!f || !f.packed || f.size <= 0 || seen.has(f.path) || cache.has(f.path)) return;
                seen.add(f.path);
                list.push(f);
            };
            add(files.get('scene.pck') || files.get('scene.chs'));
            add(files.get('gameexe.dat') || files.get('gameexe.chs'));
            for (const [p, f] of files) {
                if (/(^|\/)font[^/]*\.(?:otf|ttf|ttc)$/i.test(p) || p.includes('font')) add(f);
            }
            for (const p of (Array.isArray(meta.startup) ? meta.startup : [])) add(files.get(norm(p)));
            for (const p of (Array.isArray(meta.startup_scene) ? meta.startup_scene : []).slice(0, 16)) add(files.get(norm(p)));
            for (const [p, f] of files) {
                if (/(^|\/)g00\/_(?:sys|title|storage|btn|data|date|lock)/i.test(p)) add(f);
                else if (/(^|\/)bgm\/bgm01\./i.test(p) || /(^|\/)wav\/_se/i.test(p)) add(f);
                if (list.length >= 36) break;
            }
            return list;
        }

        let startupWarmupPromise = null;
        let launcherModule;
        if (tuning && new URLSearchParams(location.search).get('prefetch') !== 'off') {
            startupWarmupPromise = (async () => {
                const candidates = collectStartupWarmupFiles();
                const executing = new Set();
                for (const file of candidates) {
                    const p = warmupCandidate(file).finally(() => executing.delete(p));
                    executing.add(p);
                    if (executing.size >= 6) await Promise.race(executing);
                }
                await Promise.all(executing);
            })();
            launcherModule = import('/galgame/siglus/pkg/game_launcher.js');
            void launcherModule.catch(() => {});
        }
        if (globalThis.RevaroCloudSaves) await globalThis.RevaroCloudSaves.prepare(meta);
        db = await openDb();
        await new Promise((resolve, reject) => {
            const request = db.transaction('files').objectStore('files').openCursor();
            request.onsuccess = () => {
                const cursor = request.result;
                if (cursor) {
                    overlay.set(cursor.key, new Uint8Array(cursor.value));
                    indexChildren(cursor.key);
                    cursor.continue();
                } else resolve();
            };
            request.onerror = () => reject(request.error);
        });
        if (globalThis.RevaroCloudSaves) {
            cloudSaves = globalThis.RevaroCloudSaves.create({
                meta,
                onReset: () => { overlay.clear(); db.close(); },
                listLocal: () => new Promise(resolve => {
                    const request = db.transaction('files').objectStore('files').openCursor();
                    const result = [];
                    request.onsuccess = () => {
                        const cursor = request.result;
                        if (cursor) {
                            if (!String(cursor.key).startsWith('__revaro_conflicts/')) result.push({ path: cursor.key, data: new Uint8Array(cursor.value) });
                            cursor.continue();
                        }
                        else resolve(result);
                    };
                    request.onerror = () => resolve(result);
                }),
                writeLocal: async (path, value) => {
                    if (cloudSaves && !cloudSaves.isCurrent()) return;
                    const key = norm(path), data = new Uint8Array(value);
                    overlay.set(key, data); indexChildren(key);
                    await new Promise(resolve => {
                        const transaction = db.transaction('files', 'readwrite');
                        transaction.objectStore('files').put(data, key);
                        transaction.oncomplete = transaction.onerror = transaction.onabort = resolve;
                    });
                },
                removeLocal: async path => db.transaction('files', 'readwrite').objectStore('files').delete(norm(path)),
            });
            globalThis.__revaroCloud = cloudSaves;
            await cloudSaves.restore();
        }
        // A configured key overrides any previously generated key in IndexedDB.
        if (meta.key_config) {
            overlay.set('key.toml', new TextEncoder().encode(meta.key_config));
            indexChildren('key.toml');
        }
        const { default: init, start_siglus_from_directory } = await (launcherModule || import('/galgame/siglus/pkg/game_launcher.js'));
        const wasmAt = performance.now();
        await init(); phase('wasm-init', wasmAt);
        if (startupWarmupPromise) {
            await Promise.race([startupWarmupPromise, new Promise(r => setTimeout(r, 1500))]);
        }
        canvas.focus();
        const engineAt = performance.now();
        await start_siglus_from_directory('siglus-canvas', JSON.stringify(
            Array.from(files, ([path, file]) => ({ path, size: file.size, lastModified: 0 })),
        ));
        phase('engine-start-inclusive', engineAt);
        if (siglusProbe.renderer.backend === 'software') startSoftwareCanvas();
        if (engineError) throw Error(engineError);
        if (!failed) {
            loading.hidden = true;
            siglusProbe.phase = 'running';
            phase('launcher-init', startupAt);
        }
    } catch (reason) {
        fail(reason);
    }
}
canvas.addEventListener('contextmenu', event => event.preventDefault());
canvas.addEventListener('wheel', event => event.preventDefault(), { passive: false });
for (const type of ['keydown', 'keyup']) canvas.addEventListener(type, event => {
    if (['F11', 'F12'].includes(event.code) || ['F11', 'F12'].includes(event.key)
        || ((event.ctrlKey || event.metaKey || event.altKey) && !['Control', 'Alt', 'Meta', 'Shift'].includes(event.key))) {
        event.stopImmediatePropagation();
    }
}, { capture: true });
start();
