import { test, expect } from '@playwright/test'
import { createHash } from 'node:crypto'

const enabled = !!process.env.E2E_STORAGE_STATE
test.skip(!enabled, 'Set E2E_STORAGE_STATE and point E2E_BASE_URL at an isolated legacy-data validation instance')
test.use({ storageState: process.env.E2E_STORAGE_STATE, launchOptions: { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH, args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } })

test('migrated catalog, all existing cloud save bytes and original resources are accessible', async ({ page }) => {
  const games = await (await page.request.get('/api/library/games')).json()
  expect(games).toHaveLength(5)
  let saves = 0
  for (const game of games) {
    const manifestResponse = await page.request.get(`/p/${game.short_id}/manifest`)
    expect(manifestResponse.status()).toBe(200)
    const manifest = await manifestResponse.json()
    expect(manifest.engine).toBe(game.engine)
    expect(manifest.entry).toBe(game.entry)
    expect(manifest.key_config).toBe(game.key_config)
    const index = await (await page.request.get(`/p/${game.short_id}/index`)).json()
    expect(index.entries.some(e => e.path.toLowerCase() === game.entry.toLowerCase())).toBeTruthy()
    const listing = await (await page.request.get(manifest.save_api)).json()
    for (const file of listing.files) {
      const response = await page.request.get(`${manifest.save_api}/${file.path}`)
      expect(response.status()).toBe(200)
      const bytes = await response.body()
      expect(bytes.length).toBe(file.size)
      expect(createHash('sha256').update(bytes).digest('hex')).toBe(file.content_hash)
      saves++
    }
    if (!manifest.directory) {
      const range = await page.request.get(manifest.archive, { headers: { range: 'bytes=0-31' } })
      expect(range.status()).toBe(206)
      expect((await range.body()).length).toBe(32)
    } else {
      const entry = index.entries.find(e => e.path.toLowerCase() === game.entry.toLowerCase())
      const resource = await page.request.get(entry.url, { headers: { range: 'bytes=0-31' } })
      expect(resource.status()).toBe(206)
      expect((await resource.body()).length).toBe(32)
    }
  }
  expect(saves).toBeGreaterThanOrEqual(10)
  await page.goto('/games')
  await expect(page.getByRole('heading', { name: 'Galgame', exact: true })).toBeVisible()
  await expect(page.locator('.game-card')).toHaveCount(5)
})

test('both retained engine binaries start the migrated real games', async ({ page }, info) => {
  test.setTimeout(300_000)
  const games = await (await page.request.get('/api/library/games')).json()
  for (const game of games) {
    await page.goto(`/p/${game.short_id}`, { waitUntil: 'domcontentloaded' })
    if (game.engine === 'siglus') {
      await page.waitForFunction(() => ['running', 'failed'].includes((window as any).siglusProbe?.phase), {}, { timeout: 90_000 })
      expect(await page.evaluate(() => (window as any).siglusProbe.phase)).toBe('running')
      await expect(page.getByRole('alert')).toBeHidden()
    } else {
      await page.waitForFunction(() => (window as any).RevaroPlayer?.snapshot()?.width > 0, {}, { timeout: 90_000 })
      await expect(page.locator('#error-overlay')).not.toHaveClass(/visible/)
    }
    expect(await page.evaluate(() => crossOriginIsolated)).toBe(true)
    await page.screenshot({ path: info.outputPath(`${game.short_id}.png`) })
  }
})
