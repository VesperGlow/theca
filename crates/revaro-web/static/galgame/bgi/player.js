// Ethornell / BGI Galgame Player for Revaro.
// Connects Revaro's cloud saves, asset Range endpoints, and audio worklet to the worker.

const MOVE = 1, DOWN = 2, UP = 3, KEY_DOWN = 4, KEY_UP = 5, WHEEL = 6, CANCEL = 7;
const LEFT = 1, RIGHT = 2;

const canvas = document.getElementById("bgi-canvas");
const loading = document.getElementById("loading");
const audioHint = document.getElementById("audio-hint");
const errorOverlay = document.getElementById("error");
const dialog = document.getElementById("prompt");

const gameBase = location.pathname.replace(/\/$/, "");
let worker = null;
let audio = null;
let cloudSaves = null;

function fail(err) {
  loading.hidden = true;
  errorOverlay.hidden = false;
  errorOverlay.textContent = String(err?.message || err);
}

// --- IndexedDB Local Saves Helper ---

function openDatabase(space) {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(`bgi-space-${space}`, 1);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains("files")) {
        request.result.createObjectStore("files");
      }
    };
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

async function loadAllSaves(space) {
  const db = await openDatabase(space);
  return new Promise((resolve, reject) => {
    const tx = db.transaction("files", "readonly");
    const store = tx.objectStore("files");
    const request = store.openCursor();
    const result = [];
    request.onsuccess = () => {
      const cursor = request.result;
      if (cursor) {
        result.push([cursor.key, new Uint8Array(cursor.value)]);
        cursor.continue();
      } else {
        resolve(result);
      }
    };
    request.onerror = () => reject(request.error);
  });
}

async function saveLocalFile(space, path, bytes) {
  const db = await openDatabase(space);
  return new Promise((resolve, reject) => {
    const tx = db.transaction("files", "readwrite");
    tx.objectStore("files").put(bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes), path);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

async function removeLocalFile(space, path) {
  const db = await openDatabase(space);
  return new Promise((resolve, reject) => {
    const tx = db.transaction("files", "readwrite");
    tx.objectStore("files").delete(path);
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

async function clearAllSaves(space) {
  const db = await openDatabase(space);
  return new Promise((resolve, reject) => {
    const tx = db.transaction("files", "readwrite");
    tx.objectStore("files").clear();
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
  });
}

// --- Font Selection ---

const SYSTEM_FONTS = [
  "Noto Sans CJK JP", "Noto Sans JP", "Yu Gothic", "Meiryo", "MS Gothic",
  "Hiragino Sans", "Hiragino Kaku Gothic ProN", "Source Han Sans JP",
  "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC",
];

async function systemFont() {
  if (!globalThis.queryLocalFonts) return null;
  const fonts = await queryLocalFonts().catch(() => []);
  for (const family of SYSTEM_FONTS) {
    const font = fonts.find((candidate) => candidate.family === family && /regular|w3|normal/i.test(candidate.style))
      || fonts.find((candidate) => candidate.family === family);
    if (font) {
      const blob = await font.blob();
      return await blob.arrayBuffer();
    }
  }
  return null;
}

async function chooseFont(entries, archiveUrl) {
  // 1. Check if the game entries contain a font file (.ttf / .otf / .ttc)
  // Sort font files so the largest font (with the most complete CJK glyph set) is chosen first
  const fontFiles = entries
    .filter((e) => !e.path.includes("/") && /\.(ttf|otf|ttc)$/i.test(e.path))
    .sort((a, b) => (b.size || 0) - (a.size || 0));
  for (const fontFile of fontFiles) {
    const start = fontFile.offset ?? fontFile.runtime?.offset ?? 0;
    const end = start + fontFile.size - 1;
    const headers = { Range: `bytes=${start}-${end}` };
    const etag = fontFile.etag || (fontFile.runtime?.object ? `"${fontFile.runtime.object}"` : null);
    if (etag) headers["If-Match"] = etag;
    const targetUrl = fontFile.url || fontFile.runtime?.url || archiveUrl;
    if (!targetUrl) continue;
    const resp = await fetch(targetUrl, { headers });
    if (resp.ok || resp.status === 206) {
      let buf = await resp.arrayBuffer();
      if (resp.status === 200 && (start > 0 || end < buf.byteLength - 1)) {
        buf = buf.slice(start, end + 1);
      }
      return buf;
    }
  }

  // 2. Try browser local fonts (Chromium Local Font Access)
  const sys = await systemFont().catch(() => null);
  if (sys) return sys;

  throw new Error("游戏需要字体文件，但在游戏目录与系统字体中均未找到可用 CJK 字体。");
}

// --- Audio Worklet ---

async function startAudio() {
  const AudioCtx = globalThis.AudioContext || globalThis.webkitAudioContext;
  if (!AudioCtx) return null;
  const timeoutPromise = new Promise((_, reject) =>
    setTimeout(() => reject(new Error("AudioWorklet initialization timed out")), 2000),
  );
  const initPromise = (async () => {
    const context = new AudioCtx();
    await context.audioWorklet.addModule("/galgame/bgi/audio-worklet.js");
    const node = new AudioWorkletNode(context, "ethornell-output", { outputChannelCount: [2] });
    node.connect(context.destination);
    const channel = new MessageChannel();
    node.port.postMessage({ port: channel.port1 }, [channel.port1]);
    return { context, port: channel.port2 };
  })();
  return await Promise.race([initPromise, timeoutPromise]);
}

// --- Dialogs ---

function openPrompt(title, text, fields, buttons) {
  document.getElementById("prompt-title").textContent = title || "";
  document.getElementById("prompt-text").textContent = text || "";
  document.getElementById("prompt-fields").replaceChildren(...fields);
  document.getElementById("prompt-buttons").replaceChildren(
    ...buttons.map(({ label, primary, action }) => {
      const element = document.createElement("button");
      element.textContent = label;
      element.value = label;
      if (primary) element.className = "primary";
      element.addEventListener("click", (event) => {
        event.preventDefault();
        dialog.close();
        action();
        canvas.focus();
      });
      return element;
    }),
  );
  dialog.showModal();
}

function confirmPrompt(id, code, text) {
  const answer = (result) => () => worker.postMessage({ type: "answer", id, result });
  const buttons =
    code === 0
      ? [{ label: "确定", primary: true, action: answer(1) }]
      : [
          { label: "否", action: answer(0) },
          { label: "是", primary: true, action: answer(1) },
        ];
  dialog.oncancel = (event) => event.preventDefault();
  openPrompt(document.title, text, [], buttons);
}

function textField(label, value, maxBytes, numeric) {
  const wrapper = document.createElement("label");
  wrapper.textContent = label || "";
  const input = document.createElement("input");
  input.value = value || "";
  if (numeric) input.inputMode = "numeric";
  if (maxBytes) input.maxLength = maxBytes;
  wrapper.append(input);
  return { wrapper, input };
}

function inputPrompt(id, request) {
  const respond = (response) => worker.postMessage({ type: "dialog", id, response: JSON.stringify(response) });
  const cancel = () => respond({ accepted: false });
  dialog.oncancel = (event) => {
    event.preventDefault();
    dialog.close();
    cancel();
  };
  const cancelButton = { label: "取消", action: cancel };
  switch (request.type) {
    case "input": {
      const fields = request.fields.map((field) =>
        textField(request.fields.length > 1 ? field.label : "", field.initial, field.max_bytes, field.numeric),
      );
      openPrompt(request.title, "", fields.map((f) => f.wrapper), [
        cancelButton,
        { label: "确定", primary: true, action: () => respond({ accepted: true, texts: fields.map((f) => f.input.value) }) },
      ]);
      break;
    }
    case "select": {
      const list = document.createElement("div");
      list.className = "options";
      request.options.forEach((option, index) => {
        const element = document.createElement("button");
        element.type = "button";
        element.textContent = option;
        element.addEventListener("click", () => {
          dialog.close();
          respond({ accepted: true, index });
          canvas.focus();
        });
        list.append(element);
      });
      openPrompt(request.title, request.prompt, [list], [cancelButton]);
      break;
    }
    default:
      cancel();
  }
}

// --- Main Launch Routine ---

(async () => {
  try {
    console.log("[bgi player] launch routine started");
    if (!("transferControlToOffscreen" in HTMLCanvasElement.prototype)) {
      throw new Error("当前浏览器不支持 OffscreenCanvas，无法运行此引擎。请使用现代 Chrome、Edge 或 Firefox。");
    }

    const manifestRes = await fetch(`${gameBase}/manifest`, { cache: "no-store" });
    if (!manifestRes.ok) {
      let detail;
      try { detail = (await manifestRes.json()).error?.message; } catch (_) {}
      throw new Error(detail ? `游戏配置加载失败: ${detail} (${manifestRes.status})` : `游戏配置加载失败 (${manifestRes.status})`);
    }
    const meta = await manifestRes.json();
    console.log("[bgi player] manifest loaded:", meta.name);

    document.title = `${meta.name} · Revaro`;

    let entries = meta.entries;
    if (!entries) {
      console.log("[bgi player] fetching index...");
      const indexRes = await fetch(`${gameBase}/index`, { cache: "no-store" });
      if (!indexRes.ok) {
        let detail;
        try { detail = (await indexRes.json()).error?.message; } catch (_) {}
        throw new Error(detail ? `游戏索引加载失败: ${detail} (${indexRes.status})` : `游戏索引加载失败 (${indexRes.status})`);
      }
      const indexMeta = await indexRes.json();
      entries = indexMeta.entries;
      meta.entries = entries;
    }
    console.log("[bgi player] entries loaded, count:", entries.length);

    if (globalThis.RevaroCloudSaves) {
      await globalThis.RevaroCloudSaves.prepare(meta);
      cloudSaves = globalThis.RevaroCloudSaves.create({
        meta,
        onReset: () => clearAllSaves(meta.save_space),
        listLocal: () => loadAllSaves(meta.save_space).then((items) => items.map(([path, data]) => ({ path, data }))),
        writeLocal: (path, data) => saveLocalFile(meta.save_space, path, data),
        deleteLocal: (path) => removeLocalFile(meta.save_space, path),
      });
    }

    console.log("[bgi player] loading saves and choosing font...");
    const saves = await loadAllSaves(meta.save_space);
    const font = await chooseFont(entries, meta.archive || `${gameBase}/archive`);
    console.log("[bgi player] font loaded, bytes:", font.byteLength);

    audio = await startAudio().catch((err) => {
      console.warn("[bgi audio] unavailable:", err);
      return null;
    });

    if (audio?.context.state === "suspended") {
      audioHint.hidden = false;
      const resume = () => {
        audio.context.resume().then(() => {
          audioHint.hidden = true;
          window.removeEventListener("pointerdown", resume);
          window.removeEventListener("keydown", resume);
        });
      };
      window.addEventListener("pointerdown", resume);
      window.addEventListener("keydown", resume);
    }

    console.log("[bgi player] transferring canvas to offscreen...");
    const offscreen = canvas.transferControlToOffscreen();
    worker = new Worker("/galgame/bgi/worker.js", { type: "module" });

    worker.onmessage = (event) => {
      const msg = event.data;
      switch (msg.type) {
        case "started":
          console.log("[bgi player] received started from worker!");
          loading.hidden = true;
          canvas.focus();
          break;
        case "error":
          console.error("[bgi player] received error from worker:", msg.message);
          fail(msg.message);
          break;
        case "save_write":
          cloudSaves?.notifyLocalWrite(msg.path, msg.bytes);
          break;
        case "save_delete":
          cloudSaves?.notifyLocalDelete(msg.path);
          break;
        case "confirm":
          confirmPrompt(msg.id, msg.code, msg.text);
          break;
        case "dialog":
          inputPrompt(msg.id, JSON.parse(msg.payload));
          break;
        case "title":
          document.title = `${msg.text} · Revaro`;
          break;
        case "closed":
          console.warn("[bgi player] worker requested close!");
          break;
      }
    };

    const dpr = window.devicePixelRatio || 1;
    const width = Math.max(1, Math.round(canvas.clientWidth * dpr));
    const height = Math.max(1, Math.round(canvas.clientHeight * dpr));

    const transfer = [offscreen];
    if (audio?.port) transfer.push(audio.port);

    const hasChineseChars = /[\u4e00-\u9fff]/.test(meta.name || "")
      || entries.some((e) => /[\u4e00-\u9fff]/.test(e.path) || /himanatu2|gbk|chs|sc/i.test(e.path));
    const isGbk = meta.gbk ?? (meta.key_config ? /gbk|cp936/i.test(meta.key_config) : hasChineseChars);

    console.log("[bgi player] posting start message to worker (gbk=" + isGbk + ")...");
    worker.postMessage({
      type: "start",
      saveSpace: meta.save_space,
      archiveUrl: meta.archive || `${gameBase}/archive`,
      entries,
      saves,
      font,
      gbk: Boolean(isGbk),
      silent: false,
      sampleRate: audio?.context.sampleRate || 48000,
      canvas: offscreen,
      width,
      height,
      audioPort: audio?.port,
    }, transfer);

    // Forward inputs to worker
    function pos(event) {
      const rect = canvas.getBoundingClientRect();
      const scale = window.devicePixelRatio || 1;
      return {
        x: Math.round((event.clientX - rect.left) * scale),
        y: Math.round((event.clientY - rect.top) * scale),
      };
    }

    canvas.addEventListener("pointerdown", (event) => {
      const p = pos(event);
      worker.postMessage({ type: "input", kind: DOWN, x: p.x, y: p.y, code: event.button === 2 ? RIGHT : LEFT, value: 0 });
    });
    canvas.addEventListener("pointerup", (event) => {
      const p = pos(event);
      worker.postMessage({ type: "input", kind: UP, x: p.x, y: p.y, code: event.button === 2 ? RIGHT : LEFT, value: 0 });
    });
    canvas.addEventListener("pointermove", (event) => {
      const p = pos(event);
      worker.postMessage({ type: "input", kind: MOVE, x: p.x, y: p.y, code: 0, value: 0 });
    });
    canvas.addEventListener("contextmenu", (event) => event.preventDefault());
    canvas.addEventListener("wheel", (event) => {
      event.preventDefault();
      worker.postMessage({ type: "input", kind: WHEEL, x: 0, y: 0, code: 0, value: Math.sign(event.deltaY) });
    }, { passive: false });

    window.addEventListener("keydown", (event) => {
      if (dialog.open) return;
      worker.postMessage({ type: "input", kind: KEY_DOWN, x: 0, y: 0, code: event.keyCode || 0, value: 0 });
    });
    window.addEventListener("keyup", (event) => {
      if (dialog.open) return;
      worker.postMessage({ type: "input", kind: KEY_UP, x: 0, y: 0, code: event.keyCode || 0, value: 0 });
    });

    window.addEventListener("resize", () => {
      const scale = window.devicePixelRatio || 1;
      const w = Math.max(1, Math.round(canvas.clientWidth * scale));
      const h = Math.max(1, Math.round(canvas.clientHeight * scale));
      worker.postMessage({ type: "resize", width: w, height: h });
    });

  } catch (error) {
    fail(error);
  }
})();
