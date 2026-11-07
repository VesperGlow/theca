import { SuperResolution } from "./sr.js";

export function createPresentation(source, identity) {
  const key = `revaro:luneri:picture:v1:${identity}`;
  let settings = { mode: "original", quality: "balanced" };
  try {
    const saved = JSON.parse(localStorage.getItem(key));
    if (["original", "cunny", "lanczos"].includes(saved?.mode))
      settings.mode = saved.mode;
    if (saved?.quality === "high") settings.quality = "high";
  } catch (_) {
    /* Storage may be disabled. */
  }
  let output = document.createElement("canvas");
  output.hidden = true;
  output.id = "luneri-output";
  output.setAttribute("aria-hidden", "true");
  source.insertAdjacentElement("afterend", output);
  const controls = document.createElement("details");
  controls.id = "luneri-picture";
  controls.innerHTML = `<summary>画质</summary><div>
        <label>缩放算法 <select aria-label="缩放算法"><option value="original">原画</option><option value="cunny">CuNNy2</option><option value="lanczos">Lanczos</option></select></label>
        <label>CuNNy2 质量 <select aria-label="CuNNy2 质量"><option value="balanced">均衡 · fast-NVL</option><option value="high">高画质 · 4x16-NVL</option></select></label>
        <small role="status"></small><a href="/galgame/upscale/cunny/SOURCE.md" target="_blank" rel="noopener">CuNNy 源码与许可</a></div>`;
  document.body.append(controls);
  const [modeSelect, qualitySelect] = controls.querySelectorAll("select"),
    status = controls.querySelector("small");
  let renderer,
    failure = "",
    rect,
    frameSource,
    disposed = false,
    contextLost = false,
    hasFrame = false;
  let generation = 0,
    frames = 0,
    slowFrames = 0,
    performanceFallback = false,
    repaint = 0;
  let captured = false;
  let current = { effective: "original", reason: "" };
  function initialize() {
    try {
      renderer = new SuperResolution(output);
    } catch (error) {
      failure = String(error.message || error);
      output.remove();
    }
  }
  initialize();
  if (settings.mode === "original") output.remove();
  function syncControls() {
    modeSelect.value = settings.mode;
    qualitySelect.value = settings.quality;
    qualitySelect.disabled = settings.mode !== "cunny";
  }
  async function loadModel() {
    const token = ++generation;
    if (!renderer || contextLost || settings.mode !== "cunny") return;
    try {
      await renderer.loadModel(settings.quality);
      if (token === generation && !disposed) schedule();
    } catch (error) {
      if (token === generation && !disposed) {
        failure = `模型不可用：${error.message || error}`;
        schedule();
      }
    }
  }
  function change() {
    settings = { mode: modeSelect.value, quality: qualitySelect.value };
    if (renderer && !contextLost) {
      failure = "";
      renderer.slow = 0;
    }
    performanceFallback = false;
    slowFrames = 0;
    if (settings.mode === "original") captured = false;
    try {
      localStorage.setItem(key, JSON.stringify(settings));
    } catch (_) {
      /* session only */
    }
    syncControls();
    loadModel();
    schedule();
    source.focus({ preventScroll: true });
  }
  modeSelect.addEventListener("change", change);
  qualitySelect.addEventListener("change", change);
  for (const type of [
    "keydown",
    "keyup",
    "pointerdown",
    "mousedown",
    "mouseup",
    "click",
    "wheel",
  ])
    controls.addEventListener(type, (event) => event.stopPropagation());
  function layout() {
    const box = source.getBoundingClientRect(),
      scale = Math.min(box.width / rect.width, box.height / rect.height);
    const cssW = rect.width * scale,
      cssH = rect.height * scale,
      dpr = devicePixelRatio || 1,
      limit = renderer?.limit || 4096;
    output.style.width = `${cssW}px`;
    output.style.height = `${cssH}px`;
    output.style.left = `${box.left + (box.width - cssW) / 2}px`;
    output.style.top = `${box.top + (box.height - cssH) / 2}px`;
    const ratio = Math.min(
      1,
      limit / (cssW * dpr),
      limit / (cssH * dpr),
      Math.sqrt((8 * 1024 * 1024) / (cssW * cssH * dpr * dpr)),
    );
    const w = Math.max(1, Math.round(cssW * dpr * ratio)),
      h = Math.max(1, Math.round(cssH * dpr * ratio));
    const resized = output.width !== w || output.height !== h;
    if (output.width !== w) output.width = w;
    if (output.height !== h) output.height = h;
    return resized;
  }
  function paint(update = false) {
    repaint = 0;
    if (!frameSource || !rect || disposed || document.hidden) return;
    if (
      settings.mode !== "original" &&
      renderer &&
      !contextLost &&
      !output.isConnected
    )
      source.insertAdjacentElement("afterend", output);
    const resized = layout(),
      wasVisible = !output.hidden && !resized;
    if (!captured && !update && frameSource.getContext("2d")) update = true;
    if (settings.mode === "original" || !renderer || contextLost) {
      renderer?.releaseModel();
      output.hidden = true;
      output.remove();
      source.classList.remove("luneri-presented");
      current = {
        effective: "original",
        reason: contextLost
          ? "增强图形上下文已丢失，使用原画"
          : renderer || settings.mode === "original"
            ? ""
            : "WebGL2 不可用，使用原画",
      };
    } else if (renderer && (update || captured)) {
      try {
        const start = performance.now();
        current = renderer.render(
          frameSource,
          rect,
          output.width,
          output.height,
          failure || performanceFallback ? "lanczos" : settings.mode,
          settings.quality,
          update,
        );
        // Measure enhancement work rather than the game's own redraw cadence:
        // a visual novel may intentionally submit frames far below 60 FPS.
        slowFrames =
          current.effective === "cunny" && performance.now() - start > 50
            ? slowFrames + 1
            : 0;
        if (slowFrames >= 12) performanceFallback = true;
        if (current.reason === "GPU 耗时过高") performanceFallback = true;
        if (performanceFallback && settings.mode === "cunny")
          current.reason = "帧率不足，已回退 Lanczos";
        if (!current.skipped) captured = true;
        // A resize clears output; keep the original visible until GPU work
        // completes. Otherwise the last enhanced frame is safe to retain.
        output.hidden = !!current.skipped && !wasVisible;
        if (output.hidden) current.effective = "original";
        if (current.skipped) {
          const readable = !!frameSource.getContext("2d");
          if (update && readable) captured = false;
          if (!update || readable) schedule();
        }
      } catch (error) {
        failure = String(error.message || error);
        renderer.releaseModel();
        try {
          current = renderer.render(
            frameSource,
            rect,
            output.width,
            output.height,
            "lanczos",
            settings.quality,
            update,
          );
          if (!current.skipped) captured = true;
          output.hidden = !!current.skipped && !wasVisible;
          if (output.hidden) current.effective = "original";
        } catch (_) {
          current = { effective: "original", reason: "增强不可用，使用原画" };
          output.hidden = true;
          source.classList.remove("luneri-presented");
        }
      }
    }
    source.classList.toggle("luneri-presented", !output.hidden && !!renderer);
    status.textContent = `${{ original: "原画", cunny: "CuNNy2", lanczos: "Lanczos" }[current.effective]} · ${rect.width}×${rect.height} → ${output.width}×${output.height}${failure ? ` · ${failure}` : current.reason ? ` · ${current.reason}` : ""}`;
  }
  function schedule() {
    if (!repaint && !disposed && hasFrame)
      repaint = requestAnimationFrame(() => paint(false));
  }
  function present(
    frame = source,
    area = { x: 0, y: 0, width: frame.width, height: frame.height },
  ) {
    if (disposed || document.hidden || !area.width || !area.height) return;
    frameSource = frame;
    rect = area;
    hasFrame = true;
    frames++;
    paint(true);
  }
  const observer = new ResizeObserver(schedule);
  observer.observe(source);
  window.addEventListener("resize", schedule);
  document.addEventListener("visibilitychange", schedule);
  output.addEventListener("webglcontextlost", (event) => {
    event.preventDefault();
    contextLost = true;
    generation++;
    captured = false;
    failure = "增强图形上下文已丢失，使用原画";
    output.hidden = true;
    source.classList.remove("luneri-presented");
    current = { effective: "original", reason: failure };
  });
  output.addEventListener("webglcontextrestored", () => {
    renderer?.dispose();
    contextLost = false;
    failure = "";
    captured = false;
    initialize();
    loadModel();
    schedule();
  });
  window.addEventListener("pagehide", (event) => {
    if (event.persisted) return;
    disposed = true;
    generation++;
    cancelAnimationFrame(repaint);
    observer.disconnect();
    renderer?.dispose();
  });
  syncControls();
  loadModel();
  return Object.freeze({
    present,
    snapshot: () => ({
      ...settings,
      ...current,
      failure,
      frames,
      source: rect ? [rect.width, rect.height] : null,
      output: [output.width, output.height],
      textureBytes: renderer?.bytes || 0,
      gpuMs: renderer?.gpuMs || 0,
    }),
  });
}
