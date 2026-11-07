const vertex = `#version 300 es
void main(){vec2 p=vec2((gl_VertexID<<1)&2,gl_VertexID&2);gl_Position=vec4(p*2.-1.,0.,1.);}`;
const copy = `#version 300 es
precision highp float;
uniform sampler2D image;uniform vec2 target;uniform vec4 crop;uniform bool flip;
out vec4 color;
void main(){vec2 uv=gl_FragCoord.xy/target;if(flip)uv.y=1.-uv.y;color=vec4(texture(image,crop.xy+uv*crop.zw).rgb,1.);}`;
const lanczos = `#version 300 es
precision highp float;
uniform sampler2D image;uniform vec2 target;uniform vec2 axis;uniform bool flip;
out vec4 color;
float kernel(float x){x=abs(x);if(x<.0001)return 1.;if(x>=3.)return 0.;x*=3.14159265359;return 3.*sin(x)*sin(x/3.)/(x*x);}
void main(){vec2 sz=vec2(textureSize(image,0)),uv=gl_FragCoord.xy/target;if(flip)uv.y=1.-uv.y;vec2 p=uv*sz-.5;float q=dot(p,axis),scale=clamp(dot(sz/target,axis),1.,4.);vec3 sum=vec3(0.);float total=0.;for(int i=-11;i<=12;i++){float d=floor(q)+float(i)-q,w=kernel(d/scale);if(w!=0.){sum+=texture(image,(p+d*axis+.5)/sz).rgb*w;total+=w;}}color=vec4(clamp(sum/total,0.,1.),1.);}`;

// Executes the official NVL weights, with RGBA8 UNORM features matching Magpie.
export class SuperResolution {
  constructor(canvas) {
    const gl = canvas.getContext("webgl2", {
      alpha: false,
      antialias: false,
      depth: false,
      stencil: false,
    });
    if (!gl) throw Error("WebGL2 不可用");
    this.gl = gl;
    this.limit = Math.min(
      gl.getParameter(gl.MAX_TEXTURE_SIZE),
      gl.getParameter(gl.MAX_RENDERBUFFER_SIZE),
      4096,
    );
    this.fbo = gl.createFramebuffer();
    this.vao = gl.createVertexArray();
    gl.bindVertexArray(this.vao);
    this.copyProgram = this.program(copy);
    this.scaleProgram = this.program(lanczos);
    this.bytes = 0;
    this.source = this.texture();
    this.input = this.texture();
    this.intermediate = this.texture();
    this.features = [];
    this.output = null;
    this.models = new Map();
    this.loading = new Map();
    this.disposed = false;
    this.timer = gl.getExtension("EXT_disjoint_timer_query_webgl2");
    this.queries = [];
    this.gpuMs = 0;
    this.slow = 0;
    this.pending = null;
    this.submittedAt = 0;
    this.lastMode = "original";
  }
  program(fragment) {
    const gl = this.gl,
      p = gl.createProgram(),
      shaders = [];
    try {
      for (const [type, text] of [
        [gl.VERTEX_SHADER, vertex],
        [gl.FRAGMENT_SHADER, fragment],
      ]) {
        const s = gl.createShader(type);
        shaders.push(s);
        gl.shaderSource(s, text);
        gl.compileShader(s);
        if (!gl.getShaderParameter(s, gl.COMPILE_STATUS))
          throw Error(gl.getShaderInfoLog(s));
        gl.attachShader(p, s);
      }
      gl.linkProgram(p);
      if (!gl.getProgramParameter(p, gl.LINK_STATUS))
        throw Error(gl.getProgramInfoLog(p));
      return p;
    } catch (e) {
      gl.deleteProgram(p);
      throw e;
    } finally {
      for (const s of shaders) gl.deleteShader(s);
    }
  }
  texture() {
    const gl = this.gl,
      t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    for (const p of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
      gl.texParameteri(gl.TEXTURE_2D, p, gl.NEAREST);
    for (const p of [gl.TEXTURE_WRAP_S, gl.TEXTURE_WRAP_T])
      gl.texParameteri(gl.TEXTURE_2D, p, gl.CLAMP_TO_EDGE);
    return { texture: t, width: 0, height: 0 };
  }
  allocate(t, w, h) {
    if (t.width === w && t.height === h) return;
    const gl = this.gl;
    this.bytes += 4 * (w * h - t.width * t.height);
    gl.bindTexture(gl.TEXTURE_2D, t.texture);
    gl.texImage2D(
      gl.TEXTURE_2D,
      0,
      gl.RGBA8,
      w,
      h,
      0,
      gl.RGBA,
      gl.UNSIGNED_BYTE,
      null,
    );
    t.width = w;
    t.height = h;
  }
  release(t) {
    if (t) {
      this.bytes -= 4 * t.width * t.height;
      this.gl.deleteTexture(t.texture);
    }
  }
  releaseModel() {
    for (const t of this.features) this.release(t);
    this.features = [];
    this.release(this.output);
    this.output = null;
  }
  async loadModel(quality) {
    if (this.models.has(quality) || this.disposed) return;
    if (this.loading.has(quality)) return this.loading.get(quality);
    const pending = (async () => {
      const source = (
        await (quality === "high"
          ? import("./cunny/4x16.js")
          : import("./cunny/fast.js"))
      ).default;
      if (this.disposed) return;
      const passes = [];
      try {
        for (const pass of source)
          passes.push({ ...pass, program: this.program(pass.shader) });
        this.models.set(quality, passes);
      } catch (error) {
        for (const pass of passes) this.gl.deleteProgram(pass.program);
        throw error;
      }
    })();
    this.loading.set(quality, pending);
    try {
      await pending;
    } finally {
      this.loading.delete(quality);
    }
  }
  bind(p, name, t, unit, linear = false) {
    const gl = this.gl;
    gl.activeTexture(gl.TEXTURE0 + unit);
    gl.bindTexture(gl.TEXTURE_2D, t.texture);
    for (const key of [gl.TEXTURE_MIN_FILTER, gl.TEXTURE_MAG_FILTER])
      gl.texParameteri(gl.TEXTURE_2D, key, linear ? gl.LINEAR : gl.NEAREST);
    gl.uniform1i(gl.getUniformLocation(p, name), unit);
  }
  target(items, w, h) {
    const gl = this.gl;
    gl.bindFramebuffer(gl.FRAMEBUFFER, items ? this.fbo : null);
    if (items) {
      for (let i = 0; i < 4; i++)
        gl.framebufferTexture2D(
          gl.FRAMEBUFFER,
          gl.COLOR_ATTACHMENT0 + i,
          gl.TEXTURE_2D,
          items[i]?.texture || null,
          0,
        );
      gl.drawBuffers(items.map((_, i) => gl.COLOR_ATTACHMENT0 + i));
      if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE)
        throw Error("增强帧缓冲不可用");
    }
    gl.viewport(0, 0, w, h);
  }
  copy(t, w, h, input, crop = [0, 0, 1, 1], flip = false, linear = false) {
    const gl = this.gl,
      p = this.copyProgram;
    this.target(t ? [t] : null, w, h);
    gl.useProgram(p);
    this.bind(p, "image", input, 0, linear);
    gl.uniform2f(gl.getUniformLocation(p, "target"), w, h);
    gl.uniform4fv(gl.getUniformLocation(p, "crop"), crop);
    gl.uniform1i(gl.getUniformLocation(p, "flip"), flip);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }
  scale(input, w, h) {
    const gl = this.gl,
      p = this.scaleProgram;
    this.allocate(this.intermediate, w, input.height);
    for (const horizontal of [true, false]) {
      this.target(
        horizontal ? [this.intermediate] : null,
        w,
        horizontal ? input.height : h,
      );
      gl.useProgram(p);
      this.bind(p, "image", horizontal ? input : this.intermediate, 0);
      gl.uniform2f(
        gl.getUniformLocation(p, "target"),
        w,
        horizontal ? input.height : h,
      );
      gl.uniform2f(
        gl.getUniformLocation(p, "axis"),
        horizontal ? 1 : 0,
        horizontal ? 0 : 1,
      );
      gl.uniform1i(gl.getUniformLocation(p, "flip"), !horizontal);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    }
  }
  poll() {
    const gl = this.gl;
    while (
      this.queries.length &&
      gl.getQueryParameter(this.queries[0], gl.QUERY_RESULT_AVAILABLE)
    ) {
      const q = this.queries.shift();
      if (!gl.getParameter(this.timer.GPU_DISJOINT_EXT)) {
        this.gpuMs = gl.getQueryParameter(q, gl.QUERY_RESULT) / 1e6;
        this.slow = this.gpuMs > 28 ? this.slow + 1 : 0;
      }
      gl.deleteQuery(q);
    }
  }
  render(source, rect, w, h, mode, quality, update = true) {
    const gl = this.gl;
    if (gl.isContextLost()) throw Error("增强图形上下文已丢失");
    this.poll();
    // Keep at most one enhancement frame in flight, even without GPU timers.
    if (this.pending) {
      if (gl.clientWaitSync(this.pending, 0, 0) === gl.TIMEOUT_EXPIRED) {
        if (
          this.lastMode === "cunny" &&
          performance.now() - this.submittedAt > 100
        )
          this.slow = 6;
        return {
          effective: this.lastMode,
          reason: "GPU 繁忙，保留上一帧",
          skipped: true,
        };
      }
      gl.deleteSync(this.pending);
      this.pending = null;
    }
    let query;
    if (this.timer && this.queries.length < 4) {
      query = gl.createQuery();
      gl.beginQuery(this.timer.TIME_ELAPSED_EXT, query);
    }
    try {
      const result = this.draw(source, rect, w, h, mode, quality, update);
      this.lastMode = result.effective;
      return result;
    } finally {
      if (query) {
        gl.endQuery(this.timer.TIME_ELAPSED_EXT);
        this.queries.push(query);
      }
      this.pending = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
      this.submittedAt = performance.now();
      gl.flush();
    }
  }
  draw(source, rect, w, h, mode, quality, update) {
    const gl = this.gl;
    gl.bindVertexArray(this.vao);
    const iw = rect.width,
      ih = rect.height;
    if (update) {
      gl.activeTexture(gl.TEXTURE0);
      this.allocate(this.source, source.width, source.height);
      gl.bindTexture(gl.TEXTURE_2D, this.source.texture);
      gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
      gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
      gl.texSubImage2D(
        gl.TEXTURE_2D,
        0,
        0,
        0,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        source,
      );
      this.allocate(this.input, iw, ih);
      this.copy(this.input, iw, ih, this.source, [
        rect.x / source.width,
        rect.y / source.height,
        iw / source.width,
        ih / source.height,
      ]);
    }
    let input = this.input,
      effective = mode,
      reason = "";
    const passes = this.models.get(quality),
      count = quality === "high" ? 8 : 6,
      upscale = w > iw || h > ih;
    // Include input, features, 2x output, separable resize and two display buffers.
    const estimate =
      4 *
      (source.width * source.height +
        iw * ih * (5 + count) +
        w * ih * 2 +
        w * h * 2);
    if (
      mode === "cunny" &&
      upscale &&
      (!passes ||
        iw * 2 > this.limit ||
        ih * 2 > this.limit ||
        estimate > 192 * 1024 * 1024 ||
        this.slow >= 6)
    ) {
      effective = "lanczos";
      reason = !passes
        ? "模型加载中"
        : this.slow >= 6
          ? "GPU 耗时过高"
          : "显存或纹理尺寸限制";
    }
    if (effective === "cunny" && upscale) {
      while (this.features.length > count) this.release(this.features.pop());
      while (this.features.length < count) this.features.push(this.texture());
      for (const t of this.features) this.allocate(t, iw, ih);
      this.output ||= this.texture();
      this.allocate(this.output, iw * 2, ih * 2);
      const textures = { INPUT: this.input, OUTPUT: this.output };
      this.features.forEach((t, i) => (textures["T" + i] = t));
      for (const pass of passes) {
        const last = pass.outputs[0] === "OUTPUT";
        this.target(
          pass.outputs.map((name) => textures[name]),
          last ? iw * 2 : iw,
          last ? ih * 2 : ih,
        );
        gl.useProgram(pass.program);
        gl.uniform2f(gl.getUniformLocation(pass.program, "size"), iw, ih);
        pass.inputs.forEach((name, i) =>
          this.bind(
            pass.program,
            name,
            textures[name],
            i,
            last && name === "INPUT",
          ),
        );
        gl.drawArrays(gl.TRIANGLES, 0, 3);
      }
      input = this.output;
    } else this.releaseModel();
    if (effective === "original")
      this.copy(
        null,
        w,
        h,
        input,
        [0, 0, 1, 1],
        true,
        !(Number.isInteger(w / iw) && Number.isInteger(h / ih)),
      );
    else this.scale(input, w, h);
    if (gl.getError() !== gl.NO_ERROR)
      throw Error("画质增强超出图形设备资源限制");
    return {
      effective: mode === "cunny" && !upscale ? "lanczos" : effective,
      reason: mode === "cunny" && !upscale ? "当前无需超分" : reason,
    };
  }
  dispose() {
    this.disposed = true;
    const gl = this.gl;
    this.releaseModel();
    for (const t of [this.source, this.input, this.intermediate])
      this.release(t);
    for (const passes of this.models.values())
      for (const pass of passes) gl.deleteProgram(pass.program);
    for (const p of [this.copyProgram, this.scaleProgram]) gl.deleteProgram(p);
    for (const q of this.queries) gl.deleteQuery(q);
    if (this.pending) gl.deleteSync(this.pending);
    gl.deleteFramebuffer(this.fbo);
    gl.deleteVertexArray(this.vao);
  }
}
