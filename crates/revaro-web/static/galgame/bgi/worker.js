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
  if (etag) xhr.setRequestHeader("If-Match", etag);
  xhr.setRequestHeader("Range", `bytes=${start}-${end}`);
  xhr.overrideMimeType("text/plain; charset=x-user-defined");
  xhr.send();
  if (xhr.status !== 206) {
    throw new Error(`Sync Range read failed (${xhr.status}) for ${url}: bytes=${start}-${end}`);
  }
  const text = xhr.responseText;
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) {
    bytes[i] = text.charCodeAt(i) & 0xff;
  }
  return bytes;
}

function fetchFull(file) {
  const targetUrl = file.url || archiveUrl;
  const fileOffset = file.offset || 0;
  if (file.method === 0 || file.method == null) {
    return fetchRange(targetUrl, fileOffset, fileOffset + file.size - 1, file.etag);
  }
  const packed = fetchRange(targetUrl, fileOffset, fileOffset + file.packed - 1, file.etag);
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
      const targetUrl = file.url || archiveUrl;
      const fileOffset = file.offset || 0;
      block = fetchRange(targetUrl, fileOffset + blockStart, fileOffset + readEnd, file.etag);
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
    const toCopy = Math.min(count - written, available);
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
    event.free();
    if (kind === 5) {
      postMessage({ type: "dialog", id: requestId, payload: engine.requestPayload(requestId) });
    } else if (kind === 2) {
      postMessage({ type: "confirm", id: requestId, code, text });
    } else if (kind === 3) {
      stopped = true;
      postMessage({ type: "closed" });
    } else if (kind === 4) {
      postMessage({ type: "title", text });
    }
  }
}

function frame(now) {
  if (stopped) return;
  try {
    engine.step(now);
    drainEvents();
  } catch (error) {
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
    report(error);
  }
}

async function start(message) {
  await init();
  setAudioSampleRate(message.sampleRate || 48000);

  saveSpace = message.saveSpace;
  archiveUrl = message.archiveUrl;
  files = message.entries;

  const listing = files.map((f) => [f.path, f.size]);

  // Preload small system files if present for instant startup
  for (let i = 0; i < files.length; i++) {
    const p = files[i].path.toLowerCase();
    if (p === "system.arc" || p === "sysprg.arc" || p === "ipl._bp") {
      try {
        memoryFiles.set(i, fetchFull(files[i]));
      } catch (e) {
        console.warn(`[bgi] pre-warm ${p} failed:`, e);
      }
    }
  }

  const saves = message.saves || [];
  engine = new WebEngine(listing, saves, new Uint8Array(message.font), Boolean(message.gbk), Boolean(message.silent));
  canvas = message.canvas;
  canvas.width = message.width;
  canvas.height = message.height;

  const renderer = await createRenderer(canvas, message.width, message.height, engine.font());
  engine.attach(renderer);

  if (message.audioPort) {
    message.audioPort.onmessage = (event) => {
      const chunk = new Float32Array(event.data * 2);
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
