import { test, expect, type Page } from '@playwright/test'
import { writeFile } from 'node:fs/promises'
import { execFileSync } from 'node:child_process'
import { displayedFrame } from './siglus-visual-helper'
const gameUrl = process.env.SIGLUS_REAL_GAME_URL

test.use({ viewport: { width: 960, height: 540 }, launchOptions: {
  ...(process.env.PLAYWRIGHT_EXECUTABLE_PATH ? { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH } : {}),
  args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'],
} })
async function ui(page: Page) { return page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}')) }
async function advance(page: Page) {
  const redraws = (await ui(page)).redraws
  await page.keyboard.down('Space')
  await page.waitForFunction(n => JSON.parse((window as any).__siglusUi || '{}').redraws > n, redraws, { timeout: 30_000 })
  await page.keyboard.up('Space')
  await page.waitForTimeout(180)
}
for (const scenario of ['cold-warm-corrupt', 'cache-off', 'prefetch-off', 'all-off', 'worker-failed', 'cache-hung'] as const) {
  test(`real game displays first frame and consecutive scenes: ${scenario}`, async ({ page }, info) => {
    test.skip(!gameUrl, 'Set SIGLUS_REAL_GAME_URL to the local Chinese Kinkoi share')
    test.setTimeout(420_000)
    expect(['127.0.0.1', 'localhost', '[::1]']).toContain(new URL(gameUrl!).hostname)
    await page.addInitScript(scenario => {
      const w = window as any
      w.__siglusProbeUi = true; w.AudioContext = undefined; w.webkitAudioContext = undefined
      Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
      if (scenario === 'worker-failed') w.Worker = class { constructor() { throw Error('Injected Worker initialization failure') } }
      const NativeWorker = w.Worker
      w.__workerStartTimes = []
      w.Worker = new Proxy(NativeWorker, { construct(Target, args) { w.__workerStartTimes.push(performance.now()); return Reflect.construct(Target, args) } })
    }, scenario)
    if (scenario === 'cache-hung') await page.route('**/galgame/siglus/resource-cache.js', route => route.fulfill({ contentType: 'text/javascript', body: 'globalThis.SiglusResourceCache = class { ready = new Promise(()=>{}); async get(){await this.ready} }' }))
    const errors: string[] = [], warnings: string[] = []
    page.on('pageerror', error => errors.push(error.message))
    page.on('console', message => {
      if (message.type() === 'error') errors.push(message.text())
      if (message.type() === 'warning' && message.text().includes('[Siglus resources]')) warnings.push(message.text())
    })
    const flags = scenario === 'cache-off' ? '&cache=off' : scenario === 'prefetch-off' ? '&prefetch=off' : scenario === 'all-off' ? '&cache=off&prefetch=off' : ''
    let knownGood: Awaited<ReturnType<typeof displayedFrame>> | undefined
    if (scenario === 'cold-warm-corrupt') {
      const patterns: string[] = []
      for (const name of ['player.js', 'resource-worker.js', 'pkg/game_launcher.js', 'pkg/game_launcher_bg.wasm']) {
        const body = execFileSync('git', ['show', `bbad8a7:crates/revaro-web/static/galgame/siglus/${name}`], { maxBuffer: 48 * 1024 * 1024 })
        const pattern = `**/galgame/siglus/${name}`; patterns.push(pattern)
        await page.route(pattern, route => route.fulfill({ body, contentType: name.endsWith('.wasm') ? 'application/wasm' : 'text/javascript' }))
      }
      await page.goto(gameUrl!, { waitUntil: 'domcontentloaded' })
      await page.waitForFunction(() => { const u = JSON.parse((window as any).__siglusUi || '{}'); return u.waiting && u.text?.includes('金色') }, null, { timeout: 90_000 })
      await page.waitForTimeout(600)
      knownGood = await displayedFrame(page, info.outputPath('known-good-dialogue.png'))
      expect(knownGood.visible).toBe(true)
      for (const pattern of patterns) await page.unroute(pattern)
    }
    const checkpoints: any[] = []
    for (const run of scenario === 'cold-warm-corrupt' ? ['cold', 'warm', 'corrupt'] : ['cold']) {
      if (run === 'corrupt') await page.evaluate(async () => {
        const cache = await caches.open('revaro-siglus-resources-v1')
        for (const key of await cache.keys()) if (!key.url.endsWith('/catalog')) await cache.put(key, new Response('corrupt cached bytes'))
      })
      await page.goto(`${gameUrl}${gameUrl!.includes('?') ? '&' : '?'}diagnostics=1${flags}`, { waitUntil: 'domcontentloaded' })
      // This game starts on a fully illustrated warning frame with audio disabled.
      await page.waitForFunction(() => (window as any).__siglusUi, {}, { timeout: 60_000 })
      await expect.poll(async () => (await displayedFrame(page)).visible, { timeout: 60_000 }).toBe(true)
      const first = await displayedFrame(page, info.outputPath(`${run}-first.png`))
      const startup = await page.evaluate(() => ({ first: (window as any).siglusDiagnostics().events.find((event: any) => event.stage === 'first-frame')?.at,
        workers: (window as any).__workerStartTimes }))
      expect(startup.first).toBeGreaterThan(0)
      for (const at of startup.workers) expect(at).toBeGreaterThan(startup.first)
      await page.waitForFunction(() => { const u = JSON.parse((window as any).__siglusUi || '{}'); return u.waiting && u.text?.includes('金色') }, null, { timeout: 90_000 })
      await page.waitForTimeout(600)
      const dialogue = await displayedFrame(page, info.outputPath(`${run}-dialogue.png`))
      expect(dialogue.visible).toBe(true)
      if (knownGood) {
        const difference = dialogue.samples.reduce((sum, value, i) => sum + Math.abs(value - knownGood!.samples[i]), 0) / dialogue.samples.length
        expect(difference, 'same displayed first dialogue as the pre-cache engine').toBeLessThan(5)
      }
      const captures: any[] = []
      let previous = ''
      // Advance through actual script commands; capture three settled scene layouts.
      for (let step = 0; step < 150 && captures.length < 3; step++) {
        const state = await ui(page)
        if (state.waiting && state.text && state.text !== previous) {
          previous = state.text
          if (step > 0 && /line=(?:72|98|1[0-9]{2}) /.test(state.status)) {
            await page.waitForTimeout(600)
            const frame = await displayedFrame(page, info.outputPath(`${run}-scene-${captures.length}.png`))
            expect(frame.visible, `rendered scene at ${state.status}`).toBe(true)
            captures.push({ status: state.status, text: state.text, frame })
          }
        }
        await advance(page)
      }
      expect(captures).toHaveLength(3)
      const pictureDifference = (a: number[], b: number[]) => a.reduce((sum, value, i) => sum + Math.abs(value - b[i]), 0) / a.length
      expect(pictureDifference(captures[0].frame.samples, dialogue.samples), 'scene rendering must replace the startup picture').toBeGreaterThan(5)
      expect(pictureDifference(captures[0].frame.samples, captures[2].frame.samples), 'displayed frames must change while advancing dialogue').toBeGreaterThan(.1)
      expect(new Set(captures.map(c => c.text)).size).toBe(3)
      expect(captures[0].status).not.toBe(captures[2].status)
      expect(await page.locator('#resource-cache').count()).toBe(0)
      await expect(page.getByRole('alert')).toBeHidden()
      const diagnostics = await page.evaluate(() => (window as any).siglusDiagnostics())
      const resources = await page.evaluate(() => (window as any).siglusResourceState())
      if (scenario === 'all-off') expect(await page.evaluate(() => (window as any).__workerStartTimes)).toEqual([])
      if (scenario === 'worker-failed' || scenario === 'cache-hung') expect(resources.disabled).toBe(true)
      checkpoints.push({ run, first, dialogue, captures, diagnostics, resources })
    }
    if (scenario === 'cold-warm-corrupt') {
      for (const checkpoint of checkpoints.slice(1)) {
        const difference = checkpoint.dialogue.samples.reduce((sum: number, value: number, i: number) => sum + Math.abs(value - checkpoints[0].dialogue.samples[i]), 0) / checkpoint.dialogue.samples.length
        expect(difference, 'same dialogue produces the same displayed picture after warm/corrupt startup').toBeLessThan(5)
      }
      expect(warnings.some(message => message.includes('checksum'))).toBe(true)
    }
    expect(errors).toEqual([])
    await writeFile(info.outputPath('visual-regression.json'), JSON.stringify({ scenario, checkpoints, errors, warnings }, null, 2))
    console.log(JSON.stringify({ scenario, runs: checkpoints.map(c => ({ run: c.run, firstFrameMs: c.diagnostics.totals['first-frame']?.ms,
      p95StallMs: c.diagnostics.p95StallMs, scenes: c.captures.map((s: any) => s.status), resources: c.resources })), warnings }))
  })
}
