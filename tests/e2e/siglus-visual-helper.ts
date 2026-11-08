import { type Page } from '@playwright/test'

// Read the composited browser screenshot inside the fitted game rectangle.
// gl.readPixels after present() can be cleared; page/UI background cannot count.
export async function displayedFrame(page: Page, path?: string) {
  const clip = await page.evaluate(() => {
    const canvas = document.querySelector('#siglus-canvas') as HTMLCanvasElement
    const rect = canvas.getBoundingClientRect(), scale = Math.min(rect.width / canvas.width, rect.height / canvas.height)
    const width = canvas.width * scale, height = canvas.height * scale
    return { x: rect.x + (rect.width - width) / 2, y: rect.y + (rect.height - height) / 2, width, height }
  })
  const screenshot = await page.screenshot({ clip, path })
  return page.evaluate(async base64 => {
    const bytes = Uint8Array.from(atob(base64), c => c.charCodeAt(0))
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
    const canvas = document.createElement('canvas'); canvas.width = 160; canvas.height = 90
    const context = canvas.getContext('2d')!; context.drawImage(bitmap, 0, 0, 160, 90); bitmap.close()
    const pixels = context.getImageData(0, 0, 160, 90).data
    let bright = 0, sum = 0, squares = 0
    const colors = new Set<number>(), samples: number[] = []
    for (let i = 0; i < pixels.length; i += 4) {
      const r = pixels[i], g = pixels[i + 1], b = pixels[i + 2], luma = (r + g + b) / 3
      if (Math.max(r, g, b) > 80) bright++
      sum += luma; squares += luma * luma
      colors.add((r >> 4) * 256 + (g >> 4) * 16 + (b >> 4))
      if (i % 64 === 0) samples.push(r, g, b)
    }
    const count = pixels.length / 4, variance = squares / count - (sum / count) ** 2
    return { visible: bright / count > .01 && colors.size > 20 && variance > 80, brightFraction: bright / count, colors: colors.size, variance, samples }
  }, screenshot.toString('base64'))
}
