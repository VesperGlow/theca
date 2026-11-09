import { test, expect, type Page } from '@playwright/test'
import { displayedFrame } from './siglus-visual-helper'

const sourceUrl = process.env.SIGLUS_REAL_GAME_URL
test.skip(!sourceUrl, 'Set SIGLUS_REAL_GAME_URL to a real local game share')
test.use({
  viewport: { width: 960, height: 540 },
  launchOptions: {
    ...(process.env.PLAYWRIGHT_EXECUTABLE_PATH ? { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH } : {}),
    ...(process.env.SIGLUS_WINDOWS_SOFTWARE ? { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } : {}),
  },
})

async function state(page: Page) {
  return page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}'))
}

async function run(page: Page, testInfo: any, suffix: string) {
  const errors: string[] = []
  const archiveRequests: string[] = []
  page.on('request', request => { if (new URL(request.url()).pathname.endsWith('/archive')) archiveRequests.push(request.url()) })
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => { if (message.type() === 'error') errors.push(message.text()) })
  await page.addInitScript(software => {
    ;(window as any).__siglusProbeUi = true
    if (software) {
      Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
      const getContext = HTMLCanvasElement.prototype.getContext
      HTMLCanvasElement.prototype.getContext = function (type: string, ...args: any[]) {
        return ['webgl2', 'webgpu'].includes(type) ? null : (getContext as any).call(this, type, ...args)
      }
    }
  }, !!process.env.SIGLUS_WINDOWS_SOFTWARE)
  const url = new URL(sourceUrl!)
  if (process.env.SIGLUS_USERNAME && process.env.SIGLUS_PASSWORD) {
    const response = await page.context().request.post(new URL('/api/auth/login', url.origin).toString(), {
      data: { username: process.env.SIGLUS_USERNAME, password: process.env.SIGLUS_PASSWORD },
      headers: { Origin: url.origin },
    })
    expect(response.ok(), await response.text()).toBe(true)
  }
  url.searchParams.set('diagnostics', '1')
  if (process.env.SIGLUS_ACCEPTANCE_CACHE_OFF) {
    url.searchParams.set('cache', 'off')
    url.searchParams.set('prefetch', 'off')
  }
  await page.goto(url.toString(), { waitUntil: 'domcontentloaded' })
  if (process.env.SIGLUS_EXPECT_RUNTIME_ONLY) {
    const response = await page.request.get(new URL(`${url.pathname}/index`, url.origin).toString())
    expect(response.ok()).toBe(true)
    const index = await response.json()
    expect(index.runtime_only).toBe(true)
    expect(index.archive).toBeNull()
    expect(index.entries.length).toBeGreaterThan(0)
    expect(index.entries.every((entry: any) => entry.direct && !entry.fallback && entry.url.includes('/runtime/'))).toBe(true)
  }
  await page.waitForFunction(() => (window as any).__siglusUi || (window as any).siglusProbe?.phase === 'failed', {}, { timeout: 90_000 })
  await expect(page.getByRole('alert')).toBeHidden()
  // The opening warning/title uses a deliberate fade. Wait for the settled
  // composited frame so a transient solid fade is never reported as a game
  // screenshot.
  await page.waitForTimeout(8_000)
  expect((await displayedFrame(page, testInfo.outputPath(`${suffix}-startup.png`))).visible).toBe(true)
  // The real title's START hit area is at logical (640,576).
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press('Space')
    await page.waitForTimeout(2_000)
  }
  await page.mouse.click(480, 432, { delay: 80 })
  await page.waitForTimeout(3_000)
  const scenes: string[] = []
  let previous = ''
  for (let i = 0; i < 45; i++) {
    await page.keyboard.press('Space')
    await page.waitForTimeout(350)
    const current = await state(page)
    if (current.status !== previous) {
      previous = current.status
      scenes.push(current.status)
      let saved: Awaited<ReturnType<typeof displayedFrame>> | undefined
      for (let retry = 0; retry < 8; retry++) {
        await page.waitForTimeout(400)
        saved = await displayedFrame(page, testInfo.outputPath(`${suffix}-scene-${scenes.length}.png`))
        if (saved.visible) break
      }
      expect(saved?.visible).toBe(true)
    }
  }
  expect(scenes.length).toBeGreaterThan(1)
  expect(await page.locator('#resource-cache').count()).toBe(0)
  expect(errors).toEqual([])
  if (process.env.SIGLUS_EXPECT_RUNTIME_ONLY) expect(archiveRequests).toEqual([])
  const diagnostics = await page.evaluate(() => (window as any).siglusDiagnostics?.())
  expect(diagnostics?.totals?.['first-frame']?.count).toBeGreaterThan(0)
  return { scenes, diagnostics, errors }
}

test('Windows real browser renders first frame and advances scenes', async ({ page }, info) => {
  test.setTimeout(180_000)
  const result = await run(page, info, 'real')
  await info.attach('siglus-performance.json', { body: JSON.stringify(result.diagnostics, null, 2), contentType: 'application/json' })
})
