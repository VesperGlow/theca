import { selectRenderer } from './renderer.js';
import { createPresentation } from '../upscale/presentation.js';
import { createDiagnostics } from './diagnostics.js';
import { createResourceLoader } from './resource-loader.js';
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
const cacheLimit = 64 * 1024 * 1024;
let cacheBytes = 0;
const perf = createDiagnostics();
const phase = (name, start, detail = {}) => perf.record(name, performance.now() - start, detail);
let loader;
let resourceCache;
const startupAt = performance.now();
if (perf.enabled) {
    const render = SuperResolution.prototype.render;
    SuperResolution.prototype.render = function (...args) {
        const started = performance.now();
        try { return render.apply(this, args); }
        finally { phase('upscale-render', started, { gpuMs: this.gpuMs || 0 }); }
    };
}
function presented() { perf.presented(); loader?.presented(); }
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
            context.close = () => {
                if (closing) return closing;
                disposedAudioContexts++;
                if (context.state === 'closed') return Promise.resolve();
                closing = nativeClose().catch(reason => {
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
            context.addEventListener('statechange', updateAudioHint);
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

function fail(reason) {
    // A Rust panic logs its cause before aborting with a generic WASM trap.
    // Keep that cause visible instead of replacing it with "unreachable".
    if (failed && /^(?:RuntimeError: )?unreachable$/i.test(reason?.message || String(reason))) return;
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
    return /^(?:AudioContext is closed\.?|Cannot (?:close|resume|suspend) a closed AudioContext\.?)$/i.test(message);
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
async function warmStartupResources() {
    const candidates = new Map();
    for (const path of ['Gameexe.dat', 'Gameexe.ini', 'Scene.pck', 'Select.ini']) {
        const file = files.get(norm(path));
        if (file) candidates.set(file.path, file);
    }
    for (const file of files.values()) {
        if (/(^|\/)(font[^/]*\.(?:otf|ttf|ttc))$/i.test(file.path)) candidates.set(file.path, file);
    }
    const started = performance.now();
    let budget = 48 * 1024 * 1024;
    await loader.startup([...candidates.values()].filter(file => {
        if (file.size > budget) return false;
        budget -= file.size; return true;
    }));
    for (const file of candidates.values()) {
        if (/\.(?:otf|ttf|ttc)$/i.test(file.path) && cache.has(file.path)) startupPins.add(file.path);
    }
    phase('startup-resources', started);
}
function read(path, retain = true) {
    const key = norm(path);
    if (overlay.has(key)) {
        record(siglusProbe.overlayReads, key);
        return overlay.get(key);
    }
    const file = files.get(key);
    if (!file) throw Error(`Missing game resource: ${path}`);
    if (voicePack?.path === file.path && voicePack.source === file) return voicePack.bytes;
    if (cache.has(file.path)) {
        const hit = cache.get(file.path);
        cache.delete(file.path);
        cache.set(file.path, hit);
        perf.record('memory-read', 0, { path: file.path, bytes: hit.length });
        return hit;
    }
    if (!file.packed) return new Uint8Array();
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
    if (retain) cacheResource(file, data);
    record(reads, { path, source: file.path, bytes: packed.length, status: xhr.status });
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
globalThis.siglusReadFile = read;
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
    const started = performance.now();
    const response = await fetch(`${gameBase}/manifest`, { cache: 'no-store' });
    // Older local harnesses expose /index only. Authorization failures never use a stale index.
    if (response.status === 404) {
        const legacy = await fetch(`${gameBase}/index`, { cache: 'no-store' });
        if (!legacy.ok) throw Error(`无法读取游戏目录（HTTP ${legacy.status}）`);
        const value = await legacy.json(); phase('resource-index', started, { hit: false }); return value;
    }
    if (!response.ok) throw Error(`无法读取游戏信息（HTTP ${response.status}）`);
    const value = await response.json();
    if (!value.content_version) {
        const index = await fetch(`${gameBase}/index`, { cache: 'no-store' });
        if (!index.ok) throw Error(`无法读取游戏目录（HTTP ${index.status}）`);
        return index.json();
    }
    resourceCache = new SiglusResourceCache(value.game_id || value.save_space, value.content_version);
    if (value.entries) { phase('resource-index', started, { hit: false, directory: true }); return value; }
    const cached = await resourceCache.get('index-v1');
    if (cached) {
        try {
            const entries = JSON.parse(new TextDecoder().decode(cached));
            if (!Array.isArray(entries) || entries.some(file => !file || typeof file.path !== 'string' || ![file.offset, file.packed, file.size].every(Number.isSafeInteger))) throw Error('Invalid cached index');
            phase('resource-index', started, { hit: true }); return { ...value, entries };
        } catch (_) { await resourceCache.remove('index-v1'); }
    }
    const index = await fetch(`${gameBase}/index`, { cache: 'no-store' });
    if (!index.ok) throw Error(`无法读取游戏目录（HTTP ${index.status}）`);
    const full = await index.json();
    if (full.content_version !== value.content_version) throw Error('游戏资源已更新，请刷新页面');
    await resourceCache.put('index-v1', new TextEncoder().encode(JSON.stringify(full.entries)));
    phase('resource-index', started, { hit: false });
    return { ...value, entries: full.entries };
}
function installCacheControls() {
    const panel = document.createElement('details'); panel.id = 'resource-cache';
    const summary = document.createElement('summary'); summary.textContent = '本地缓存'; panel.append(summary);
    const description = document.createElement('p'); description.textContent = '默认按需缓存。完整缓存仅下载游戏资源，存档仍与服务端同步。'; panel.append(description);
    const download = document.createElement('button'); download.textContent = '缓存完整游戏'; panel.append(download);
    const cancel = document.createElement('button'); cancel.textContent = '取消下载'; cancel.hidden = true; panel.append(cancel);
    const clear = document.createElement('button'); clear.textContent = '清理资源缓存'; panel.append(clear);
    const progress = document.createElement('progress'); progress.max = 1; progress.value = 0; progress.hidden = true; panel.append(progress);
    const status = document.createElement('p'); status.setAttribute('role', 'status'); panel.append(status);
    let active = false;
    download.onclick = async () => {
        if (active) return;
        active = true; download.disabled = clear.disabled = true; cancel.hidden = false; progress.hidden = false;
        status.textContent = '正在准备完整缓存…';
        try {
            await loader.cacheAll([...files.values()], ({ done, total }) => {
                progress.value = done / total;
                status.textContent = `${(done / 1024 ** 2).toFixed(1)} / ${(total / 1024 ** 2).toFixed(1)} MiB`;
            });
            status.textContent = '游戏资源已完整缓存';
        } catch (error) { status.textContent = error.name === 'AbortError' ? '已取消，完成的缓存会保留' : error.message; }
        finally { active = false; download.disabled = clear.disabled = false; cancel.hidden = true; }
    };
    cancel.onclick = () => loader.cancel();
    clear.onclick = async () => {
        clear.disabled = download.disabled = true;
        try { await loader.clear(); await resourceCache?.clear(); status.textContent = '游戏资源缓存已清理'; }
        catch (_) { status.textContent = '缓存清理失败，可重新尝试'; }
        finally { clear.disabled = download.disabled = false; }
    };
    if (perf.enabled) {
        const exportButton = document.createElement('button'); exportButton.textContent = '导出性能诊断'; exportButton.onclick = () => globalThis.siglusExportDiagnostics(); panel.append(exportButton);
    }
    for (const type of ['pointerdown', 'pointerup', 'keydown', 'keyup', 'wheel']) panel.addEventListener(type, event => event.stopPropagation());
    document.body.append(panel);
}
async function start() {
    try {
        siglusProbe.renderer = await selectRenderer();
        globalThis.siglusRendererBackend = siglusProbe.renderer.backend;
        if (siglusProbe.renderer.backend === 'software') {
            const dpr = globalThis.devicePixelRatio || 1;
            canvas.width = Math.max(1, Math.round(canvas.clientWidth * dpr));
            canvas.height = Math.max(1, Math.round(canvas.clientHeight * dpr));
        }
        meta = await loadIndex();
        if (!meta.directory && meta.archive_size != null) {
            for (const file of meta.entries) file.total = meta.archive_size;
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
        loader = createResourceLoader({ files, archiveUrl, cache: { has: path => cache.has(path) || voicePack?.path === path }, retain: (file, bytes) => {
            if (/\.ovk$/i.test(file.path) && bytes.length <= voicePackLimit) voicePack = { path: file.path, source: file, bytes };
            else cacheResource(file, bytes);
            record(reads, { path: file.path, source: file.path, bytes: file.packed, status: 206, prefetch: true });
        }, perf });
        await loader.configure(meta);
        globalThis.siglusResourceState = () => ({ ...loader.snapshot(), rawBytes: cacheBytes, rawLimit: cacheLimit });
        installCacheControls();
        await warmStartupResources();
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
        const { default: init, start_siglus_from_directory, siglus_wasm_config_resources } = await import('/galgame/siglus/pkg/game_launcher.js');
        const wasmAt = performance.now();
        await init(); phase('wasm-init', wasmAt);
        if (siglus_wasm_config_resources) {
            const configAt = performance.now();
            await loader.configureReferences(JSON.parse(siglus_wasm_config_resources()));
            phase('configured-resources', configAt);
        }
        canvas.focus();
        await start_siglus_from_directory('siglus-canvas', JSON.stringify(
            Array.from(files, ([path, file]) => ({ path, size: file.size, lastModified: 0 })),
        ));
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
