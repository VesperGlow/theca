import { test, expect } from "@playwright/test";

// Real Chromium/WebGL2 contexts and shader compilation using SwiftShader.
test.use({
  launchOptions: {
    executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH,
    args: ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"],
  },
});

async function fixture(page: any, identity = "game-a") {
  await page.route("**/luneri-picture-check", (route: any) =>
    route.fulfill({
      contentType: "text/html",
      body: `<!doctype html>
    <link rel="stylesheet" href="/galgame/upscale/presentation.css">
    <style>body{margin:0;background:#000}#source{width:100vw;height:100vh;object-fit:contain}</style>
    <canvas id="source" width="32" height="24" tabindex="0"></canvas>`,
    }),
  );
  await page.goto("/luneri-picture-check");
  await page.evaluate(async (identity: string) => {
    const { createPresentation } = await import(
      /* @vite-ignore */ "/galgame/upscale/presentation.js"
    );
    const source = document.querySelector("#source") as HTMLCanvasElement;
    const ctx = source.getContext("2d")!;
    ctx.fillStyle = "#d05020";
    ctx.fillRect(0, 0, 32, 12);
    ctx.fillStyle = "#2050d0";
    ctx.fillRect(0, 12, 32, 12);
    ctx.fillStyle = "#fff";
    ctx.font = "8px sans-serif";
    ctx.fillText("文 A", 3, 10);
    (window as any).picture = createPresentation(source, identity);
    (window as any).picture.present();
    (window as any).clicks = [];
    source.addEventListener("mousedown", (e: MouseEvent) =>
      (window as any).clicks.push([e.clientX, e.clientY]),
    );
  }, identity);
}

// Interpret the original HLSL convolution literals independently, including
// row-vector matrix multiplication and UNORM rounding after each hidden pass.
function reference(
  source: string,
  bytes: number[],
  width: number,
  height: number,
  high: boolean,
) {
  const textures: Record<string, number[][][]> = {
    INPUT: Array.from({ length: height }, (_, y) =>
      Array.from({ length: width }, (_, x) =>
        bytes
          .slice((y * width + x) * 4, (y * width + x) * 4 + 4)
          .map((v) => v / 255),
      ),
    ),
  };
  const clamp = (x: number) => Math.min(1, Math.max(0, x));
  const sample = (name: string, x: number, y: number) =>
    textures[name][Math.max(0, Math.min(height - 1, y))][
      Math.max(0, Math.min(width - 1, x))
    ];
  const bilinear = (x: number, y: number) => {
    const ix = Math.floor(x),
      iy = Math.floor(y),
      fx = x - ix,
      fy = y - iy;
    return [0, 1, 2].map(
      (c) =>
        sample("INPUT", ix, iy)[c] * (1 - fx) * (1 - fy) +
        sample("INPUT", ix + 1, iy)[c] * fx * (1 - fy) +
        sample("INPUT", ix, iy + 1)[c] * (1 - fx) * fy +
        sample("INPUT", ix + 1, iy + 1)[c] * fx * fy,
    );
  };
  const result = new Array(width * height * 16).fill(255);
  const passes = source.split(/\/\/!PASS \d+\n/).slice(1);
  for (const pass of passes) {
    const final = /\/\/!OUT OUTPUT/.test(pass);
    const macros = Object.fromEntries(
      [...pass.matchAll(/#define L(\d)\(x, y\).*?O\((\w+), x, y\)/g)].map(
        (m) => [m[1], m[2]],
      ),
    );
    const outputs = /\/\/!OUT (.*)/.exec(pass)![1].split(", ");
    const next = Object.fromEntries(
      outputs.map((name) => [
        name,
        Array.from({ length: height }, () =>
          Array.from({ length: width }, () => [0, 0, 0, 0]),
        ),
      ]),
    );
    for (let y = 0; y < height; y++)
      for (let x = 0; x < width; x++) {
        const regs: Record<string, number[]> = Object.fromEntries(
          [0, 1, 2, 3].map((i) => [`r${i}`, [0, 0, 0, 0]]),
        );
        const variables: Record<string, number[]> = {};
        const ops = pass.slice(pass.indexOf("void Pass")).split("\n");
        for (const line of ops) {
          for (const sampleOp of line.matchAll(
            /(s\d_\d_\d) = L(\d)\(([-\d.]+), ([-\d.]+)\)/g,
          )) {
            let value = sample(
              macros[sampleOp[2]],
              x + Number(sampleOp[3]),
              y + Number(sampleOp[4]),
            );
            if (pass.includes("DESC in"))
              value = high
                ? value.slice(0, 3)
                : [value[0] * 0.299 + value[1] * 0.587 + value[2] * 0.114];
            variables[sampleOp[1]] = value;
          }
          let m = /^\s*(r\d) = V4\(([^)]+)\);/.exec(line);
          if (m) regs[m[1]] = m[2].split(",").map(Number);
          m = /^\s*(r\d) \+= V4\(([^)]+)\);/.exec(line);
          if (m)
            regs[m[1]] = regs[m[1]].map(
              (v, i) => v + Number(m![2].split(",")[i]),
            );
          m = /^\s*(r\d) \+= mul\((s\d_\d_\d), M(?:4|3x4)\(([^)]+)\)\);/.exec(
            line,
          );
          if (m) {
            const [, reg, variable, literals] = m;
            const input = variables[variable];
            const weights = literals.split(",").map(Number);
            regs[reg] ||= [0, 0, 0, 0];
            for (let c = 0; c < 4; c++)
              for (let k = 0; k < weights.length / 4; k++)
                regs[reg][c] += input[k] * weights[k * 4 + c];
          }
          const scalar = /^\s*(r\d) \+= V4\(([^)]+)\) \* (s\d_\d_\d);/.exec(
            line,
          );
          if (scalar) {
            const weights = scalar[2].split(",").map(Number),
              value = variables[scalar[3]][0];
            regs[scalar[1]] = regs[scalar[1]].map(
              (v, i) => v + value * weights[i],
            );
          }
        }
        if (!final)
          outputs.forEach((name, i) => {
            next[name][y][x] = regs[`r${i}`].map(
              (v) => Math.round(clamp(v) * 255) / 255,
            );
          });
        else
          for (let lane = 0; lane < 4; lane++) {
            const dx = lane % 2,
              dy = Math.floor(lane / 2),
              rgb = bilinear(x + (dx ? 0.25 : -0.25), y + (dy ? 0.25 : -0.25));
            let out: number[];
            if (high) out = rgb.map((v, c) => clamp(v + regs[`r${c}`][lane]));
            else {
              const yv = clamp(
                rgb[0] * 0.299 +
                  rgb[1] * 0.587 +
                  rgb[2] * 0.114 +
                  regs.r0[lane],
              );
              const u = rgb[0] * -0.169 + rgb[1] * -0.331 + rgb[2] * 0.5,
                v = rgb[0] * 0.5 + rgb[1] * -0.419 + rgb[2] * -0.081;
              out = [
                yv - 0.00093 * u + 1.401687 * v,
                yv - 0.3437 * u - 0.71417 * v,
                yv + 1.77216 * u + 0.00099 * v,
              ];
            }
            out.forEach((v, c) => {
              result[((y * 2 + dy) * width * 2 + x * 2 + dx) * 4 + c] =
                Math.round(clamp(v) * 255);
            });
          }
      }
    Object.assign(textures, next);
  }
  return result;
}

for (const quality of ["balanced", "high"])
  test(`official ${quality} NVL convolutions match an independent CPU reference`, async ({
    page,
  }) => {
    await fixture(page);
    const result = await page.evaluate(async (quality) => {
      const { SuperResolution } = await import(
        /* @vite-ignore */ "/galgame/upscale/sr.js"
      );
      const input = document.createElement("canvas");
      input.width = 5;
      input.height = 4;
      const ctx = input.getContext("2d")!,
        data = ctx.createImageData(5, 4);
      for (let i = 0; i < data.data.length; i++)
        data.data[i] =
          i % 4 === 3 ? 255 : (i * 79 + Math.floor(i / 4) * 43) % 256;
      ctx.putImageData(data, 0, 0);
      const output = document.createElement("canvas");
      output.width = 10;
      output.height = 8;
      const pipeline = new SuperResolution(output);
      await pipeline.loadModel(quality);
      const state = pipeline.render(
        input,
        { x: 0, y: 0, width: 5, height: 4 },
        10,
        8,
        "cunny",
        quality,
      );
      const pixels = new Uint8Array(10 * 8 * 4),
        gl = pipeline.gl;
      gl.readPixels(0, 0, 10, 8, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
      const topDown = Array.from(pixels).map(
        (_, i) => pixels[(7 - Math.floor(i / 40)) * 40 + (i % 40)],
      );
      pipeline.dispose();
      const hlsl = await (
        await fetch(
          `/galgame/upscale/cunny/CuNNy-${quality === "high" ? "4x16" : "fast"}-NVL.hlsl`,
        )
      ).text();
      return { state, pixels: topDown, input: Array.from(data.data), hlsl };
    }, quality);
    expect(result.state.effective).toBe("cunny");
    const expected = reference(
      result.hlsl,
      result.input,
      5,
      4,
      quality === "high",
    );
    const errors = result.pixels.map((v: number, i: number) =>
      Math.abs(v - expected[i]),
    );
    expect(Math.max(...errors)).toBeLessThanOrEqual(3);
    expect(
      errors.reduce((a: number, b: number) => a + b, 0) / errors.length,
    ).toBeLessThan(0.7);
  });

test("modes and quality persist by game; aspect, pointer input and DPR remain aligned", async ({
  page,
}) => {
  await fixture(page);
  await page.locator("#luneri-picture summary").click();
  await page.getByLabel("缩放算法").selectOption("cunny");
  await page.getByLabel("CuNNy2 质量").selectOption("high");
  await expect
    .poll(() =>
      page.evaluate(() => (window as any).picture.snapshot().effective),
    )
    .toBe("cunny");
  const box = await page.locator("#luneri-output").boundingBox();
  expect(box!.width / box!.height).toBeCloseTo(4 / 3, 2);
  await page.mouse.click(640, 360);
  expect(await page.evaluate(() => (window as any).clicks)).toEqual([
    [640, 360],
  ]);
  await fixture(page);
  expect(
    await page.evaluate(() => (window as any).picture.snapshot().quality),
  ).toBe("high");
  expect(
    await page.evaluate(() => (window as any).picture.snapshot().mode),
  ).toBe("cunny");
  await fixture(page, "game-b");
  expect(
    await page.evaluate(() => (window as any).picture.snapshot().mode),
  ).toBe("original");
  await page.locator("#luneri-picture summary").click();
  await page.getByLabel("缩放算法").selectOption("lanczos");
  await page.setViewportSize({ width: 390, height: 844 });
  await expect
    .poll(
      async () => (await page.locator("#luneri-output").boundingBox())?.width,
    )
    .toBeCloseTo(390, 0);
  const portrait = await page.locator("#luneri-output").boundingBox();
  expect(portrait!.height).toBeCloseTo(292.5, 0);
});

test("model failure falls back to Lanczos and returns model texture memory on mode changes", async ({
  page,
}) => {
  await fixture(page);
  await page.locator("#luneri-picture summary").click();
  await page.getByLabel("缩放算法").selectOption("cunny");
  await expect
    .poll(() =>
      page.evaluate(() => (window as any).picture.snapshot().effective),
    )
    .toBe("cunny");
  const before = await page.evaluate(
    () => (window as any).picture.snapshot().textureBytes,
  );
  await page.getByLabel("缩放算法").selectOption("original");
  await expect
    .poll(() =>
      page.evaluate(() => (window as any).picture.snapshot().textureBytes),
    )
    .toBeLessThan(before);
  await page.route("**/cunny/4x16.js", (route) => route.abort());
  await page.getByLabel("缩放算法").selectOption("cunny");
  await page.getByLabel("CuNNy2 质量").selectOption("high");
  await expect
    .poll(() =>
      page.evaluate(() => (window as any).picture.snapshot().effective),
    )
    .toBe("lanczos");
  await expect(page.locator("#luneri-output")).toBeVisible();
});

test("browsers without WebGL2 keep the original canvas visible and interactive", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const getContext = HTMLCanvasElement.prototype.getContext;
    HTMLCanvasElement.prototype.getContext = function (
      kind: string,
      ...args: any[]
    ) {
      if (kind === "webgl2") return null;
      return (getContext as any).call(this, kind, ...args);
    };
  });
  await fixture(page, "no-webgl2");
  await page.locator("#luneri-picture summary").click();
  await page.getByLabel("缩放算法").selectOption("lanczos");
  await expect
    .poll(() =>
      page.evaluate(() => (window as any).picture.snapshot().effective),
    )
    .toBe("original");
  await expect(page.locator("#source")).not.toHaveClass(/luneri-presented/);
  expect(
    await page.evaluate(() => (window as any).picture.snapshot().reason),
  ).toContain("WebGL2");
  await page.mouse.click(640, 360);
  expect(await page.evaluate(() => (window as any).clicks)).toEqual([
    [640, 360],
  ]);
});

test("double-density output and a lost enhancement context keep the engine canvas usable", async ({
  browser,
}) => {
  const context = await browser.newContext({
    viewport: { width: 640, height: 480 },
    deviceScaleFactor: 2,
  });
  const page = await context.newPage();
  try {
    await fixture(page);
    await page.locator("#luneri-picture summary").click();
    await page.getByLabel("缩放算法").selectOption("lanczos");
    await expect
      .poll(() =>
        page.evaluate(() => (window as any).picture.snapshot().output),
      )
      .toEqual([1280, 960]);
    const box = await page.locator("#luneri-output").boundingBox();
    expect(box?.width).toBe(640);
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.evaluate(() =>
      (document.querySelector("#luneri-output") as HTMLCanvasElement)
        .getContext("webgl2")!
        .getExtension("WEBGL_lose_context")!
        .loseContext(),
    );
    await expect(page.locator("#source")).not.toHaveClass(/luneri-presented/);
    await page.mouse.click(320, 240);
    expect(await page.evaluate(() => (window as any).clicks)).toEqual([
      [320, 240],
    ]);
    expect(errors).toEqual([]);
  } finally {
    await context.close();
  }
});

for (const engine of [
  { name: "Kirikiri", url: process.env.E2E_GALGAME_URL, canvas: "#canvas" },
  {
    name: "Siglus",
    url: process.env.SIGLUS_REAL_GAME_URL,
    canvas: "#siglus-canvas",
  },
]) {
  test(`real ${engine.name} uses CuNNy on final output and retains native size`, async ({
    page,
  }, testInfo) => {
    test.skip(
      !engine.url,
      "Requires a local, legally supplied real-game fixture",
    );
    test.setTimeout(120_000);
    expect(["localhost", "127.0.0.1", "[::1]"]).toContain(
      new URL(engine.url!).hostname,
    );
    const errors: string[] = [];
    page.on("pageerror", (error) => errors.push(error.message));
    await page.setViewportSize({ width: 2304, height: 1296 });
    await page.goto(engine.url!);
    await page.waitForFunction(
      () => (window as any).LuneriPicture?.snapshot().frames > 3,
    );
    const native = await page
      .locator(engine.canvas)
      .evaluate((canvas: HTMLCanvasElement) => [canvas.width, canvas.height]);
    await page.locator("#luneri-picture summary").click();
    await page.getByLabel("缩放算法").selectOption("cunny");
    await expect
      .poll(
        () =>
          page.evaluate(
            () => (window as any).LuneriPicture.snapshot().effective,
          ),
        { timeout: 30_000 },
      )
      .toBe("cunny");
    const state = await page.evaluate(() =>
      (window as any).LuneriPicture.snapshot(),
    );
    expect(state.source).toEqual(native);
    expect(state.textureBytes).toBeLessThan(192 * 1024 * 1024);
    await page.screenshot({
      path: testInfo.outputPath(`${engine.name}-cunny.png`),
    });
    await page.getByLabel("缩放算法").selectOption("lanczos");
    await expect
      .poll(() =>
        page.evaluate(() => (window as any).LuneriPicture.snapshot().effective),
      )
      .toBe("lanczos");
    await page.setViewportSize({ width: 390, height: 844 });
    await expect
      .poll(() =>
        page.evaluate(() => (window as any).LuneriPicture.snapshot().output[0]),
      )
      .toBe(390);
    const box = await page.locator("#luneri-output").boundingBox();
    expect(box!.width / box!.height).toBeCloseTo(native[0] / native[1], 2);
    expect(
      await page
        .locator(engine.canvas)
        .evaluate((canvas: HTMLCanvasElement) => [canvas.width, canvas.height]),
    ).toEqual(native);
    await page.getByLabel("缩放算法").selectOption("original");
    await expect(page.locator(engine.canvas)).not.toHaveClass(
      /luneri-presented/,
    );
    expect(errors).toEqual([]);
    await testInfo.attach("enhancement", {
      body: JSON.stringify(state),
      contentType: "application/json",
    });
  });
}
