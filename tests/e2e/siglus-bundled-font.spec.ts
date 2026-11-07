import { test, expect } from '@playwright/test'

test('real WASM supplies missing Chinese glyphs without game fonts at the primary em size', async ({ page }) => {
  await page.route('**/siglus-font-check', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Font verification</title>' }))
  await page.goto('/siglus-font-check')
  const text = '…这一带，看起来变化非常大啊。谢让们够见灿烂辉欢纯简贯彻织国漢永金あA「'
  const coverage = await page.evaluate(async text => {
    // No game font files: exercise the packaged engine and its real rasterizer.
    Object.assign(window, { siglusListDir: () => [], siglusFileExists: () => false })
    const engine = await import(/* @vite-ignore */ '/galgame/siglus/pkg/game_launcher.js')
    await engine.default()
    return JSON.parse(engine.siglus_wasm_font_probe(text))
  }, text)
  expect(coverage.glyphs.map((g: any) => g.character).join('')).toBe(text)
  const fallback = coverage.glyphs.filter((g: any) => g.primary_glyph === 0)
  expect(fallback.length).toBeGreaterThan(10)
  const reference = coverage.glyphs.find((g: any) => g.character === '国')
  for (const glyph of coverage.glyphs) {
    expect(glyph.resolved_glyph, glyph.character).toBeGreaterThan(0)
    expect(glyph.ink_pixels, glyph.character).toBeGreaterThan(0)
    if (glyph.primary_glyph > 0) {
      expect(glyph.resolved_glyph).toBe(glyph.primary_glyph)
      expect(glyph.source).toBe(coverage.primary)
      expect(glyph.raster_scale).toBe(40)
    } else {
      expect(glyph.source).toBe('assets/fonts/NotoSansCJKsc-Regular.otf')
      expect(glyph.advance).toBeCloseTo(reference.advance, 3)
      expect(glyph.em_pixels).toBe(reference.em_pixels)
      expect(glyph.width).toBeGreaterThanOrEqual(28)
      expect(glyph.height).toBeGreaterThanOrEqual(28)
      expect(glyph.width).toBeLessThanOrEqual(42)
      expect(glyph.height).toBeLessThanOrEqual(42)
      const center = glyph.ymin + glyph.height / 2
      expect(Math.abs(center - (reference.ymin + reference.height / 2))).toBeLessThanOrEqual(6)
    }
  }
  expect(new Set(fallback.map((g: any) => g.bitmap_hash)).size).toBe(fallback.length)
})
