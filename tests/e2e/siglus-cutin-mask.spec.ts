import { test, expect } from '@playwright/test'
import { writeFile } from 'node:fs/promises'

const gameUrl = process.env.SIGLUS_REAL_GAME_URL

test.describe.configure({ mode: 'parallel' })

test.use({ launchOptions: { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH, args: ['--enable-unsafe-swiftshader', '--use-angle=swiftshader'] } })

for (const backend of ['software', 'gl'] as const) {
  test(`prologue balloon cutin clips all children with its mask (${backend})`, async ({ page }, testInfo) => {
    test.skip(!gameUrl, 'Set SIGLUS_REAL_GAME_URL to a local Chinese Kinkoi share')
    test.setTimeout(600_000)
    expect(['localhost', '127.0.0.1', '[::1]']).toContain(new URL(gameUrl!).hostname)
    await page.setViewportSize({ width: 1280, height: 720 })
    await page.addInitScript(({ backend }) => {
      const w = window as any
      w.__siglusProbeUi = true
      w.__siglusProbeSprites = true
      // The visual regression needs deterministic silent playback.
      w.AudioContext = undefined
      w.webkitAudioContext = undefined
      Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
      if (backend === 'software') {
        const getContext = HTMLCanvasElement.prototype.getContext
        HTMLCanvasElement.prototype.getContext = function (type: string, ...args: any[]): any {
          return ['webgl2', 'webgpu'].includes(type) ? null : (getContext as any).call(this, type, ...args)
        }
      }
    }, { backend })
    const errors: string[] = []
    page.on('pageerror', error => errors.push(error.message))
    await page.goto(gameUrl!, { waitUntil: 'domcontentloaded' })
    await page.waitForFunction(() => (window as any).__siglusUi, {}, { timeout: 90_000 })
    expect(await page.evaluate(() => (window as any).siglusProbe.renderer.backend)).toBe(backend)
    await page.locator('canvas').click()
    let found = false
    for (let i = 0; i < 1000; i++) {
      const ui = await page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}'))
      const text = ui.text || ''
      if (i % 100 === 0) console.log(backend, i, ui.status)
      if (text.includes('有紧急情况') || text.includes('公主被绑架')) { found = true; break }
      await page.keyboard.down('Space')
      await page.waitForTimeout(80)
      await page.keyboard.up('Space')
      await page.waitForTimeout(200)
    }
    expect(found, 'reach the reported dialogue without a save file').toBe(true)
    await page.waitForTimeout(1000)
    const state = await page.evaluate(() => ({
      ui: JSON.parse((window as any).__siglusUi),
      sprites: JSON.parse((window as any).__siglusSprites),
    }))
    const cutin = state.sprites.filter((s: any) => /cutin_frame_balloon_s\.g00/.test(s.image))
    expect(cutin.length).toBe(2)
    for (const sprite of cutin) {
      expect(sprite.mask).toContain('cutin_frame_balloon_s_mask.g00')
      expect(sprite.mask_offset).toEqual([-660, 160])
    }
    const face = state.sprites.find((s: any) => /bs1_sy_.*base/.test(s.image))
    expect(face?.mask).toContain('cutin_frame_balloon_s_mask.g00')
    // The bs3 portrait is a scripted close-up; preserve its real scale.
    const closeup = state.sprites.find((s: any) => /bs3_er_.*base/.test(s.image))
    expect(closeup?.scale).toEqual([1, 1])
    expect(closeup?.mask).toBeNull()
    const screenshot = await page.screenshot({ path: testInfo.outputPath(`cutin-${backend}.png`) })
    const pixels = await page.evaluate(async base64 => {
      const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0))
      const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
      const canvas = document.createElement('canvas')
      canvas.width = bitmap.width; canvas.height = bitmap.height
      const ctx = canvas.getContext('2d')!
      ctx.drawImage(bitmap, 0, 0)
      const { data } = ctx.getImageData(0, 0, canvas.width, canvas.height)
      let blue = 0, count = 0
      for (let y = Math.floor(canvas.height * .15); y < canvas.height * .75; y++) {
        for (let x = 0; x < canvas.width * .65; x++) {
          const i = (y * canvas.width + x) * 4
          if (data[i] < 4 && Math.abs(data[i + 1] - 158) < 4 && Math.abs(data[i + 2] - 220) < 4) blue++
          count++
        }
      }
      return { blue, count, fraction: blue / count }
    }, screenshot.toString('base64'))
    expect(pixels.fraction, 'the opaque blue exterior must be clipped from the final frame').toBeLessThan(.04)
    await writeFile(testInfo.outputPath(`cutin-${backend}.json`), JSON.stringify({ ...state, pixels }, null, 2))
    expect(errors).toEqual([])
  })
}
