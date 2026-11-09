import { test, expect } from '@playwright/test'

test('KiriKiri prefetch follows references observed in executed scripts', async ({ page }) => {
  await page.route('**/kirikiri-resource-check', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }))
  await page.goto('/kirikiri-resource-check')
  await page.evaluate(async () => {
    await import(/* @vite-ignore */ '/galgame/kirikiri2/vlfs.js')
    const fs: any = (window as any).VLFS
    fs.registerBlobFile('/scene.ks', new Blob([`storage="bg/next.png"\nwave="voice/line.ogg"`]))
    fs.registerBlobFile('/bg/next.png', new Blob([new Uint8Array(256 * 1024).fill(7)]))
    fs.registerBlobFile('/voice/line.ogg', new Blob([new Uint8Array([1, 2, 3])]))
    const fd = fs.open('/scene.ks', 0)
    await fs.read(fd, 1024)
    fs.close(fd)
  })
  await expect.poll(() => page.evaluate(() => (window as any).krkrResourceState?.() || (window as any).VLFS.stats())).toMatchObject({
    diagnostics: { prefetchQueued: 2 },
  })
  await expect.poll(() => page.evaluate(() => (window as any).VLFS.stats().diagnostics.prefetchHit)).toBeGreaterThan(0)
})
