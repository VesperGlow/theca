// High-fidelity AudioWorkletProcessor for Ethornell / BGI Galgame Engine.
// Provides a low-jitter multi-buffered audio queue with soft limiting and anti-pop fading.

const CHUNK = 2048;          // frames per request (~42.7ms at 48kHz)
const TARGET_QUEUE = 12288;   // optimal buffer depth (~256ms at 48kHz)
const LOW_QUEUE = 6144;       // refill trigger threshold (~128ms)
const MAX_IN_FLIGHT = 3;      // allowed in-flight requests to prevent starving

function softLimit(x) {
  if (x > 1.0) return 1.0 - 0.25 / (x + 0.25);
  if (x < -1.0) return -1.0 + 0.25 / (-x + 0.25);
  return x;
}

class EthornellOutput extends AudioWorkletProcessor {
  constructor() {
    super();
    this.chunks = [];
    this.offset = 0; // frames consumed from chunks[0]
    this.queued = 0;
    this.feed = null;
    this.inFlight = 0;
    this.lastLeft = 0;
    this.lastRight = 0;

    this.port.onmessage = (event) => {
      this.feed = event.data.port;
      this.feed.onmessage = (message) => {
        const chunk = message.data;
        this.chunks.push(chunk);
        this.queued += chunk.length / 2;
        this.inFlight = Math.max(0, this.inFlight - 1);
      };
      // Pre-fill buffer immediately upon connection
      this.requestMore();
    };
  }

  requestMore() {
    if (!this.feed) return;
    while (
      this.inFlight < MAX_IN_FLIGHT &&
      this.queued + this.inFlight * CHUNK < TARGET_QUEUE
    ) {
      this.inFlight++;
      this.feed.postMessage(CHUNK);
    }
  }

  process(_inputs, outputs) {
    const [left, right] = outputs[0];
    const len = left.length;

    for (let i = 0; i < len; i += 1) {
      const chunk = this.chunks[0];
      if (!chunk) {
        // Softly fade out to avoid DC pop on underflow
        this.lastLeft *= 0.8;
        this.lastRight *= 0.8;
        left[i] = this.lastLeft;
        if (right) right[i] = this.lastRight;
        continue;
      }

      const l = chunk[this.offset * 2];
      const r = right ? chunk[this.offset * 2 + 1] : l;

      // Soft limiting ensures zero hard clipping / crackling on volume peaks
      this.lastLeft = softLimit(l);
      this.lastRight = softLimit(r);

      left[i] = this.lastLeft;
      if (right) right[i] = this.lastRight;

      this.offset += 1;
      this.queued -= 1;

      if (this.offset * 2 >= chunk.length) {
        this.chunks.shift();
        this.offset = 0;
      }
    }

    if (this.queued < LOW_QUEUE || this.queued + this.inFlight * CHUNK < TARGET_QUEUE) {
      this.requestMore();
    }

    return true;
  }
}

registerProcessor("ethornell-output", EthornellOutput);
