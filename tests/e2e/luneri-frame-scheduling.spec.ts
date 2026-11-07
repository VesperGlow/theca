import { test, expect } from '@playwright/test'

test.use({ launchOptions: {
  executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH,
  args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'],
} })

async function fixture(page: any) {
  await page.route('**/luneri-frame-check', (route: any) => route.fulfill({
    contentType: 'text/html',
    body: '<!doctype html><link rel="stylesheet" href="/galgame/upscale/presentation.css"><style>body{margin:0}#source{width:100vw;height:100vh}</style><canvas id="source" width="64" height="36"></canvas>',
  }))
  await page.goto('/luneri-frame-check')
}

test('enhancement coalesces frames and shows the live canvas while the GPU is busy', async ({ page }) => {
  await page.route('**/galgame/upscale/sr.js', route => route.fulfill({
    contentType: 'text/javascript',
    body: `export class SuperResolution {
      limit = 4096; bytes = 0;
      loadModel() {} releaseModel() {} dispose() {}
      render(source) {
        window.uploads ||= [];
        window.uploads.push([...source.getContext('2d').getImageData(0, 0, 1, 1).data]);
        return { effective: 'lanczos', skipped: !!window.gpuBusy };
      }
    }`,
  }))
  await fixture(page)
  const first = await page.evaluate(async () => {
    const { createPresentation } = await import(/* @vite-ignore */ '/galgame/upscale/presentation.js')
    localStorage.setItem('revaro:luneri:picture:v1:frames', JSON.stringify({ mode: 'lanczos' }))
    const source = document.querySelector('#source') as HTMLCanvasElement
    const ctx = source.getContext('2d')!
    const picture = (window as any).picture = createPresentation(source, 'frames')
    await new Promise<void>(resolve => requestAnimationFrame(() => {
      for (let i = 0; i < 8; i++) {
        ctx.fillStyle = i === 7 ? '#00ff00' : '#ff0000'
        ctx.fillRect(0, 0, 64, 36)
        picture.present()
      }
      ;(window as any).synchronousUploads = (window as any).uploads?.length || 0
      requestAnimationFrame(() => resolve())
    }))
    return { synchronous: (window as any).synchronousUploads, uploads: (window as any).uploads }
  })
  expect(first).toEqual({ synchronous: 0, uploads: [[0, 255, 0, 255]] })
  await expect(page.locator('#source')).toHaveClass(/luneri-presented/)
  await page.evaluate(() => { (window as any).gpuBusy = true; (window as any).picture.present() })
  await expect(page.locator('#source')).not.toHaveClass(/luneri-presented/)
  await expect(page.locator('#luneri-output')).toBeHidden()
  await page.evaluate(() => {
    const ctx = (document.querySelector('#source') as HTMLCanvasElement).getContext('2d')!
    ctx.fillStyle = '#0000ff'; ctx.fillRect(0, 0, 64, 36)
    ;(window as any).picture.present()
    ;(window as any).gpuBusy = false
  })
  await expect(page.locator('#source')).toHaveClass(/luneri-presented/)
  expect(await page.evaluate(() => (window as any).uploads.at(-1))).toEqual([0, 0, 255, 255])
})

test('deferred enhancement preserves a WebGL frame after its backbuffer is discarded', async ({ page }) => {
  // Retain only the test's enhancement output so its pixels can be read after
  // the browser composites it. The engine canvas keeps its default discard.
  await page.addInitScript(() => {
    const getContext = HTMLCanvasElement.prototype.getContext
    HTMLCanvasElement.prototype.getContext = function (kind: string, options?: any): any {
      return (getContext as any).call(this, kind, this.id === 'luneri-output'
        ? { ...options, preserveDrawingBuffer: true } : options)
    }
  })
  await fixture(page)
  const result = await page.evaluate(async () => {
    const { createPresentation } = await import(/* @vite-ignore */ '/galgame/upscale/presentation.js')
    localStorage.setItem('revaro:luneri:picture:v1:gl-frame', JSON.stringify({ mode: 'lanczos' }))
    const source = document.querySelector('#source') as HTMLCanvasElement
    const gl = source.getContext('webgl2', { alpha: false, preserveDrawingBuffer: false })!
    const picture = createPresentation(source, 'gl-frame')
    await new Promise<void>(resolve => requestAnimationFrame(() => {
      gl.clearColor(1, 0.25, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT)
      picture.present()
      resolve()
    }))
    await new Promise(resolve => setTimeout(resolve, 250))
    const output = document.querySelector('#luneri-output') as HTMLCanvasElement
    const ctx = document.createElement('canvas').getContext('2d')!
    ctx.drawImage(output, 0, 0)
    return { pixel: [...ctx.getImageData(16, 16, 1, 1).data], discarded: !gl.getContextAttributes()!.preserveDrawingBuffer, state: picture.snapshot() }
  })
  expect(result.discarded).toBe(true)
  expect(result.pixel[0]).toBeGreaterThan(250)
  expect(result.pixel[1]).toBeGreaterThan(60)
  expect(result.pixel[1]).toBeLessThan(68)
  expect(result.pixel[2]).toBe(0)
  expect(result.state.effective).toBe('lanczos')
  expect(result.state.failure).toBe('')
})
