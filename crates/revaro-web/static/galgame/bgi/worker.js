// Ethornell/BGI Engine Web Worker for Revaro.
// Manages the WebEngine instance, renders to OffscreenCanvas, handles audio rendering,
// streams archive bytes on demand with block-level caching, and bridges saves to IndexedDB.

import init, {
  WebEngine,
  createRenderer,
  renderAudio,
  setAudioSampleRate,
} from "./pkg/ethornell_web.js";

const BLOCK_SIZE = 512 * 1024;
const MAX_BLOCKS = 256; // 128MB LRU block cache

let files = [];
let archiveUrl = "";
let saveSpace = "";
let stopped = false;
let engine = null;
let canvas = null;

const memoryFiles = new Map();
const blockCache = new Map();

// --- Functions imported by wasm module from global scope ---

function fetchRange(url, start, end, etag) {
  const xhr = new XMLHttpRequest();
  xhr.open("GET", url, false);
  xhr.responseType = "arraybuffer";
  if (etag) xhr.setRequestHeader("If-Match", etag);
  xhr.setRequestHeader("Range", `bytes=${start}-${end}`);
  xhr.send();
  if (xhr.status !== 206 && xhr.status !== 200) {
    console.error(`[bgi worker] fetchRange FAILED status=${xhr.status} for ${url} bytes=${start}-${end}`);
    throw new Error(`Sync Range read failed (${xhr.status}) for ${url}: bytes=${start}-${end}`);
  }
  let bytes = new Uint8Array(xhr.response || new ArrayBuffer(0));
  if (xhr.status === 200 && (start > 0 || end < bytes.length - 1)) {
    bytes = bytes.subarray(start, end + 1);
  }
  return bytes;
}

function fetchFull(file) {
  const targetUrl = file.url || file.runtime?.url || archiveUrl;
  const fileOffset = file.offset ?? file.runtime?.offset ?? 0;
  const etag = file.etag || (file.runtime?.object ? `"${file.runtime.object}"` : null);
  if (file.method === 0 || file.method == null) {
    return fetchRange(targetUrl, fileOffset, fileOffset + file.size - 1, etag);
  }
  const packed = fetchRange(targetUrl, fileOffset, fileOffset + file.packed - 1, etag);
  const inflate = (typeof self.fflate !== "undefined" && self.fflate.inflateSync)
    || (typeof fflate !== "undefined" && fflate.inflateSync);
  if (inflate) {
    return inflate(packed, { out: new Uint8Array(file.size) });
  }
  throw new Error(`Deflate unsupported for ${file.path}`);
}

globalThis.ethornellReadAt = (id, offset, out) => {
  const file = files[id];
  if (!file) throw new Error(`no file id ${id}`);
  const count = Math.min(out.length, Math.max(0, file.size - offset));
  if (count <= 0) return 0;

  if (offset % (1024 * 1024) === 0 || out.length > 65536) {
    console.log(`[bgi worker] readAt: file=${file.path} offset=${offset} len=${out.length}`);
  }

  let full = memoryFiles.get(id);
  if (full) {
    out.set(full.subarray(offset, offset + count));
    return count;
  }

  if (file.size <= 1024 * 1024) {
    full = fetchFull(file);
    memoryFiles.set(id, full);
    out.set(full.subarray(offset, offset + count));
    return count;
  }

  let written = 0;
  while (written < count) {
    const curOffset = offset + written;
    const blockIndex = Math.floor(curOffset / BLOCK_SIZE);
    const blockStart = blockIndex * BLOCK_SIZE;
    const blockKey = `${id}:${blockIndex}`;

    let block = blockCache.get(blockKey);
    if (!block) {
      const readEnd = Math.min(file.size, blockStart + BLOCK_SIZE) - 1;
      const targetUrl = file.url || file.runtime?.url || archiveUrl;
      const fileOffset = file.offset ?? file.runtime?.offset ?? 0;
      const etag = file.etag || (file.runtime?.object ? `"${file.runtime.object}"` : null);
      block = fetchRange(targetUrl, fileOffset + blockStart, fileOffset + readEnd, etag);
      if (blockCache.size >= MAX_BLOCKS) {
        const oldest = blockCache.keys().next().value;
        blockCache.delete(oldest);
      }
      blockCache.set(blockKey, block);
    } else {
      blockCache.delete(blockKey);
      blockCache.set(blockKey, block);
    }

    const inBlockOffset = curOffset - blockStart;
    const available = block.length - inBlockOffset;
    if (available <= 0) {
      console.error(`[bgi worker] block ${blockKey} underflow: len=${block.length}, inBlockOffset=${inBlockOffset}`);
      break;
    }
    const toCopy = Math.min(count - written, available);
    if (toCopy <= 0) break;
    out.set(block.subarray(inBlockOffset, inBlockOffset + toCopy), written);
    written += toCopy;
  }
  return written;
};

// --- Saves in IndexedDB ---

let dbPromise = null;

function getDb(space) {
  if (dbPromise) return dbPromise;
  dbPromise = new Promise((resolve, reject) => {
    const dbName = `bgi-space-${space}`;
    const request = indexedDB.open(dbName, 1);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains("files")) {
        request.result.createObjectStore("files");
      }
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  return dbPromise;
}

function saveLocal(path, bytes) {
  getDb(saveSpace).then((db) => {
    const tx = db.transaction("files", "readwrite");
    tx.objectStore("files").put(bytes.slice(), path);
  }).catch((err) => console.warn("[bgi saves] write failed", err));
}

function removeLocal(path) {
  getDb(saveSpace).then((db) => {
    const tx = db.transaction("files", "readwrite");
    tx.objectStore("files").delete(path);
  }).catch((err) => console.warn("[bgi saves] delete failed", err));
}

globalThis.ethornellSaveUserFile = (path, bytes) => {
  saveLocal(path, bytes);
  postMessage({ type: "save_write", path, bytes: bytes.slice() });
};

globalThis.ethornellRemoveUserFile = (path) => {
  removeLocal(path);
  postMessage({ type: "save_delete", path });
};

// --- Loop and Event Draining ---

const nextFrame = globalThis.requestAnimationFrame
  ? (cb) => requestAnimationFrame(cb)
  : (cb) => setTimeout(() => cb(performance.now()), 16);

function report(error) {
  stopped = true;
  postMessage({ type: "error", message: String(error?.message || error) });
}

function drainEvents() {
  for (;;) {
    const event = engine.pollEvent();
    if (!event) return;
    const { kind, requestId, code, text } = event;
    console.log("[bgi worker event]", { kind, requestId, code, text });
    event.free();
    if (kind === 5) {
      postMessage({ type: "dialog", id: requestId, payload: engine.requestPayload(requestId) });
    } else if (kind === 2) {
      postMessage({ type: "confirm", id: requestId, code, text });
    } else if (kind === 3) {
      stopped = true;
      console.log("[bgi worker] engine closed (kind 3)");
      postMessage({ type: "closed" });
    } else if (kind === 4) {
      console.log("[bgi worker] window title:", text);
      postMessage({ type: "title", text });
    }
  }
}

let frameCount = 0;
let lastAudioPump = 0;
let hasActiveAudio = false;
const dummyAudioChunk = new Float32Array(512);

function frame(now) {
  if (stopped) return;
  try {
    frameCount++;
    if (frameCount % 60 === 1) {
      console.log(`[bgi worker] frame #${frameCount}, now=${Math.round(now)}`);
    }
    // Only pump dummy audio if AudioWorklet is NOT driving it (e.g. headless, muted, or suspended for >1s),
    // preventing Kira's command queue from overflowing (128 commands max).
    // NEVER steal audio frames while AudioWorklet is actively requesting sound!
    if (!hasActiveAudio || (now - lastAudioPump > 1000)) {
      lastAudioPump = now;
      renderAudio(dummyAudioChunk);
    }
    engine.step(now);
    drainEvents();
  } catch (error) {
    console.error("[bgi worker] step error:", error);
    report(error);
    return;
  }
  nextFrame(frame);
}

function guarded(action) {
  if (!engine || stopped) return;
  try {
    action();
    drainEvents();
  } catch (error) {
    console.error("[bgi worker] guarded error:", error);
    report(error);
  }
}

async function start(message) {
  console.log("[bgi worker] start() running, initializing wasm...");
  await init();
  console.log("[bgi worker] wasm initialized!");
  setAudioSampleRate(message.sampleRate || 48000);

  saveSpace = message.saveSpace;
  archiveUrl = message.archiveUrl;
  files = message.entries;

  const listing = files.map((f) => [f.path, f.size]);
  console.log("[bgi worker] total listing entries:", listing.length);

  // Preload small system files if present for instant startup
  for (let i = 0; i < files.length; i++) {
    const p = files[i].path.toLowerCase();
    if (p === "system.arc" || p === "sysprg.arc" || p === "ipl._bp" || p === "bgi.hvl" || p === "version.pak") {
      try {
        console.log(`[bgi worker] pre-warming ${p}...`);
        memoryFiles.set(i, fetchFull(files[i]));
      } catch (e) {
        console.warn(`[bgi] pre-warm ${p} failed:`, e);
      }
    }
  }

  const saves = message.saves || [];
  console.log("[bgi worker] creating WebEngine (gbk=" + message.gbk + ")...");
  engine = new WebEngine(listing, saves, new Uint8Array(message.font), Boolean(message.gbk), Boolean(message.silent));
  console.log("[bgi worker] WebEngine created!");
  canvas = message.canvas;
  canvas.width = message.width;
  canvas.height = message.height;

  console.log("[bgi worker] creating renderer (canvas=" + message.width + "x" + message.height + ")...");
  const renderer = await createRenderer(canvas, message.width, message.height, engine.font());
  console.log("[bgi worker] renderer created, attaching...");
  engine.attach(renderer);
  console.log("[bgi worker] renderer attached!");

  if (message.audioPort) {
    message.audioPort.onmessage = (event) => {
      hasActiveAudio = true;
      lastAudioPump = performance.now();
      const frames = event.data;
      const chunk = new Float32Array(frames * 2);
      renderAudio(chunk);
      message.audioPort.postMessage(chunk, [chunk.buffer]);
    };
  }

  drainEvents();
  postMessage({ type: "started" });
  nextFrame(frame);
}

onmessage = (event) => {
  const message = event.data;
  switch (message.type) {
    case "start":
      start(message).catch(report);
      break;
    case "input":
      guarded(() => engine.input(message.kind, message.x, message.y, message.code, message.value));
      break;
    case "resize":
      guarded(() => {
        canvas.width = message.width;
        canvas.height = message.height;
        engine.resize(message.width, message.height);
      });
      break;
    case "pause":
      guarded(() => engine.pause(message.mask));
      break;
    case "answer":
      guarded(() => engine.completeRequest(message.id, message.result));
      break;
    case "dialog":
      guarded(() => engine.completeDialog(message.id, message.response));
      break;
    case "close":
      guarded(() => engine.requestClose());
      break;
  }
};
