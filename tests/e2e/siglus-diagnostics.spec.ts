import { test, expect } from '@playwright/test'

test('opt-in diagnostics report percentiles and separate submission from compositor opportunity', async ({ page }) => {
  await page.route('**/diagnostic-check?*', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html><canvas id="siglus-canvas"></canvas>' }))
  await page.goto('/diagnostic-check?diagnostics=1')
  await page.evaluate(async () => {
    const { createDiagnostics } = await import(/* @vite-ignore */ '/galgame/siglus/diagnostics.js')
    const perf = createDiagnostics()
    for (const ms of [1, 2, 3, 4, 50]) perf.record('image-decode-main', ms)
    perf.record('memory-read', 0); perf.record('runtime-network-wait', 3)
    perf.record('resource-ready', 0, { source: 'block-memory' })
    ;(window as any).siglusSceneTiming('main', performance.now() - 10)
    perf.presented()
  })
  await page.waitForFunction(() => (window as any).siglusDiagnostics().totals['first-compositor-opportunity'])
  const result = await page.evaluate(() => (window as any).siglusDiagnostics())
  expect(result.totals['image-decode-main']).toMatchObject({ count: 5, p50Ms: 3, p95Ms: 50, maxMs: 50 })
  expect(result.totals['scene-to-compositor-opportunity'].ms).toBeGreaterThanOrEqual(10)
  expect(result.cache).toMatchObject({ memoryHits: 1, networkReads: 1, blockMemoryHits: 1 })
  expect(result.presentationTiming).toContain('physical display scanout is not measured')
})

test('texture diagnostics preserve readonly contexts and original upload errors', async ({ page }) => {
  await page.route('**/diagnostic-safe?*', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html><canvas id="siglus-canvas"></canvas>' }))
  await page.goto('/diagnostic-safe?diagnostics=1')
  const result = await page.evaluate(async () => {
    const { createDiagnostics, installTextureDiagnostics } = await import(/* @vite-ignore */ '/galgame/siglus/diagnostics.js')
    const readonly = Object.freeze({ getExtension() { throw Error('No timer'); }, texImage2D() { return 7; } })
    const throwing = { getExtension() { return null; }, texImage2D() { throw Error('Original upload failure'); } }
    let next: any = readonly
    HTMLCanvasElement.prototype.getContext = function () { return next } as any
    installTextureDiagnostics(createDiagnostics())
    const canvas = document.querySelector('canvas')!
    const same = canvas.getContext('webgl2') === (readonly as any)
    next = throwing
    let message
    try { (canvas.getContext('webgl2') as any).texImage2D() } catch (error) { message = String(error) }
    return { same, value: readonly.texImage2D(), message }
  })
  expect(result).toEqual({ same: true, value: 7, message: 'Error: Original upload failure' })
})

test('WebGL upload diagnostics preserve actual texture pixels without synchronous GPU waits', async ({ page }) => {
  await page.route('**/diagnostic-gl?*', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html><canvas id="siglus-canvas"></canvas>' }))
  await page.goto('/diagnostic-gl?diagnostics=1')
  const result = await page.evaluate(async () => {
    const { createDiagnostics, installTextureDiagnostics } = await import(/* @vite-ignore */ '/galgame/siglus/diagnostics.js')
    installTextureDiagnostics(createDiagnostics())
    const gl = document.querySelector('canvas')!.getContext('webgl2')!
    if (!gl) throw Error('WebGL2 required for upload regression test')
    const texture = gl.createTexture(), framebuffer = gl.createFramebuffer()
    gl.bindTexture(gl.TEXTURE_2D, texture)
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 2, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([10, 20, 30, 255, 40, 50, 60, 128]))
    gl.bindFramebuffer(gl.FRAMEBUFFER, framebuffer)
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, texture, 0)
    const pixels = new Uint8Array(8)
    // Only the test reads back pixels; diagnostic code never calls readPixels.
    gl.readPixels(0, 0, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixels)
    const error = gl.getError()
    gl.deleteFramebuffer(framebuffer); gl.deleteTexture(texture)
    return { pixels: [...pixels], error, timing: (window as any).siglusDiagnostics().totals['texture-upload-cpu'] }
  })
  expect(result.pixels).toEqual([10, 20, 30, 255, 40, 50, 60, 128])
  expect(result.error).toBe(0)
  expect(result.timing.count).toBe(1)
})
