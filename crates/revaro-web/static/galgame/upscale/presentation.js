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
  const status = document.createElement("span");
  status.hidden = true;
  let renderer,
    failure = "",
    rect,
    frameSource,
    capture,
    captureContext,
    disposed = false,
    contextLost = false,
    hasFrame = false;
  let generation = 0,
    frames = 0,
    slowFrames = 0,
    performanceFallback = false,
    repaint = 0,
    frameDirty = false;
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
  function captureFrame(frame) {
    // The engine's WebGL canvas normally has preserveDrawingBuffer disabled,
    // so its backbuffer may be discarded before the next animation frame. A
    // synchronous copy here is cheap compared with the enhancement passes and
    // keeps the deferred renderer from ever sampling a cleared frame.
    if (frame.getContext("2d")) return frame;
    if (!capture) {
      capture = document.createElement("canvas");
      captureContext = capture.getContext("2d", { alpha: false });
    }
    if (!captureContext) return frame;
    if (capture.width !== frame.width) capture.width = frame.width;
    if (capture.height !== frame.height) capture.height = frame.height;
    captureContext.drawImage(frame, 0, 0);
    return capture;
  }
  function paint() {
    repaint = 0;
    if (!frameSource || !rect || disposed || document.hidden) return;
    if (
      settings.mode !== "original" &&
      renderer &&
      !contextLost &&
      !output.isConnected
    )
      source.insertAdjacentElement("afterend", output);
    layout();
    // A game can submit several complete GL frames before the browser gets a
    // chance to paint.  Only upload the newest one to the enhancement context;
    // replaying every intermediate frame makes scene changes compete with the
    // engine for the GPU.
    let update = frameDirty;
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
        if (!current.skipped) {
          captured = true;
          frameDirty = false;
        }
        output.hidden = !captured;
        if (output.hidden) {
          current.effective = "original";
          source.classList.remove("luneri-presented");
        }
        if (current.skipped) {
          // Keep retrying with the newest frame.  The renderer's fence check is
          // non-blocking, so this does not stall the main thread.
          schedule();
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
          if (!current.skipped) {
            captured = true;
            frameDirty = false;
          }
          output.hidden = !captured;
          if (output.hidden) {
            current.effective = "original";
            source.classList.remove("luneri-presented");
            schedule();
          }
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
      repaint = requestAnimationFrame(paint);
  }
  function present(
    frame = source,
    area = { x: 0, y: 0, width: frame.width, height: frame.height },
  ) {
    if (disposed || document.hidden || !area.width || !area.height) return;
    frameSource =
      settings.mode !== "original" && renderer && !contextLost
        ? captureFrame(frame)
        : frame;
    rect = area;
    hasFrame = true;
    frameDirty = true;
    frames++;
    schedule();
  }
  function dispose() {
    if (disposed) return;
    disposed = true;
    generation++;
    cancelAnimationFrame(repaint);
    observer.disconnect();
    window.removeEventListener("resize", schedule);
    document.removeEventListener("visibilitychange", schedule);
    window.removeEventListener("pagehide", onPageHide);
    output.removeEventListener("webglcontextlost", onContextLost);
    output.removeEventListener("webglcontextrestored", onContextRestored);
    renderer?.dispose();
    renderer = null;
    if (capture) {
      capture.width = 0;
      capture.height = 0;
      capture = null;
      captureContext = null;
    }
    output.remove();
  }
  const observer = new ResizeObserver(schedule);
  observer.observe(source);
  window.addEventListener("resize", schedule);
  document.addEventListener("visibilitychange", schedule);
  function onContextLost(event) {
    event.preventDefault();
    contextLost = true;
    generation++;
    captured = false;
    failure = "增强图形上下文已丢失，使用原画";
    output.hidden = true;
    source.classList.remove("luneri-presented");
    current = { effective: "original", reason: failure };
  }
  function onContextRestored() {
    renderer?.dispose();
    contextLost = false;
    failure = "";
    captured = false;
    initialize();
    loadModel();
    schedule();
  }
  function onPageHide(event) {
    if (event.persisted) return;
    dispose();
  }
  output.addEventListener("webglcontextlost", onContextLost);
  output.addEventListener("webglcontextrestored", onContextRestored);
  window.addEventListener("pagehide", onPageHide);
  loadModel();
  return Object.freeze({
    present,
    dispose,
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
