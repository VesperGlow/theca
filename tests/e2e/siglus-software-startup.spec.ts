import { test, expect } from '@playwright/test'
import { mkdir, writeFile } from 'node:fs/promises'
import { dirname } from 'node:path'

const gameUrl = process.env.SIGLUS_REAL_GAME_URL

for (const scenario of [
  { name: 'desktop', width: 1280, height: 720, dpr: 1 },
  { name: 'wide desktop', width: 2549, height: 1242, dpr: 1 },
  { name: 'double density', width: 1275, height: 621, dpr: 2 },
]) {
  test.describe(scenario.name, () => {
    test.use({ viewport: { width: scenario.width, height: scenario.height }, deviceScaleFactor: scenario.dpr })
    test('software startup draws the whole warning background before any input', async ({ page }, testInfo) => {
      test.skip(!gameUrl, 'Set SIGLUS_REAL_GAME_URL to a local game share')
      test.setTimeout(60_000)
      expect(['localhost', '127.0.0.1', '[::1]']).toContain(new URL(gameUrl!).hostname)
      await page.addInitScript(() => {
        ;(window as any).__siglusProbeUi = true
        Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
        const getContext = HTMLCanvasElement.prototype.getContext
        HTMLCanvasElement.prototype.getContext = function (type: string, ...args: any[]): any {
          return ['webgl2', 'webgpu'].includes(type) ? null : (getContext as any).call(this, type, ...args)
        }
      })
      const errors: string[] = []
      page.on('pageerror', error => errors.push(error.message))
      await page.goto(gameUrl!, { waitUntil: 'domcontentloaded' })
      // The first colored startup frame must cover the framebuffer already.
      // Waiting for dialogue or sending a click would miss the reported bug.
      await page.waitForFunction(() => {
        const frame = (window as any).__siglusSoftwareFrame
        const size = (window as any).__siglusSoftwareSize
        if (!frame || !size) return false
        const canvas = document.querySelector('canvas') as HTMLCanvasElement
        if (canvas.width !== size[0] || canvas.height !== size[1]) return false
        const pixel = canvas.getContext('2d')!.getImageData(Math.floor(size[0] * .2), Math.floor(size[1] * .2), 1, 1).data
        return Math.max(...pixel.slice(0, 3)) > 80
      }, {}, { timeout: 30_000 })
      const initial = await page.evaluate(() => {
        const frame = (window as any).__siglusSoftwareFrame
        const [width, height] = (window as any).__siglusSoftwareSize
        const canvas = document.querySelector('canvas') as HTMLCanvasElement
        const context = canvas.getContext('2d')!
        return {
          status: JSON.parse((window as any).__siglusUi || '{}').status,
          backend: (window as any).siglusProbe.renderer.backend,
          frameSize: [width, height],
          canvasSize: [canvas.width, canvas.height],
          cssSize: [canvas.clientWidth, canvas.clientHeight],
          pixels: [0.1, 0.5, 0.9].flatMap(y => [0.1, 0.5, 0.9].map(x => {
            // The engine buffer can contain a transparent fade. Check the
            // opaque final canvas that the browser actually displays.
            return { x, y, rgba: Array.from(context.getImageData(Math.floor(width * x), Math.floor(height * y), 1, 1).data) }
          })),
        }
      })
      expect(initial.backend).toBe('software')
      expect(initial.status).toContain('_start')
      for (const pixel of initial.pixels) {
        expect(pixel.rgba[3], `background opacity at ${pixel.x},${pixel.y}`).toBe(255)
        expect(Math.max(...pixel.rgba.slice(0, 3)), `background color at ${pixel.x},${pixel.y}`).toBeGreaterThan(80)
      }
      // The native framebuffer stays fixed. The final display preserves its
      // aspect ratio at every DPR; input must invert that fitted rectangle.
      await expect.poll(() => page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}').viewport))
        .toEqual([0, 0, ...initial.frameSize])
      for (const [x, y] of [[.17, .33], [.83, .67]]) {
        const scale = Math.min(scenario.width / initial.frameSize[0], scenario.height / initial.frameSize[1])
        const displayW = initial.frameSize[0] * scale, displayH = initial.frameSize[1] * scale
        await page.mouse.move((scenario.width - displayW) / 2 + displayW * x, (scenario.height - displayH) / 2 + displayH * y)
        await expect.poll(async () => {
          const point = await page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}').mouse)
          if (!point) return false
          return Math.abs(point[0] - initial.frameSize[0] * x) <= 2 && Math.abs(point[1] - initial.frameSize[1] * y) <= 2
        }).toBe(true)
      }
      await expect(page.getByRole('alert')).toBeHidden()
      expect(errors).toEqual([])
      const output = testInfo.outputPath('first-frame.json')
      await mkdir(dirname(output), { recursive: true })
      await writeFile(output, JSON.stringify({ scenario, initial, errors }, null, 2))
      await page.screenshot({ path: testInfo.outputPath('startup.png') })
      console.log(JSON.stringify({ scenario: scenario.name, initial }))
    })
  })
}
