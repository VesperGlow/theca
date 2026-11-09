import { test, expect, type Page, type BrowserContext } from '@playwright/test'
import { readFile, writeFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { displayedFrame } from './siglus-visual-helper'

const sourceUrl = process.env.SIGLUS_REAL_GAME_URL
const runs = Math.max(1, Math.min(10, Number(process.env.SIGLUS_BENCHMARK_RUNS) || 1))
const compare = process.env.SIGLUS_BENCHMARK_COMPARE === '1'
const defaults = process.env.SIGLUS_ACCEPTANCE_DEFAULTS === '1' && !compare
const viewport = { width: Number(process.env.SIGLUS_VIEWPORT_WIDTH) || 960, height: Number(process.env.SIGLUS_VIEWPORT_HEIGHT) || 540 }
const localAssets = process.env.SIGLUS_LOCAL_ASSETS === '1'
const root = fileURLToPath(new URL('../..', import.meta.url))
test.skip(!sourceUrl, 'Set SIGLUS_REAL_GAME_URL to a real game preview')
test.use({
  trace: 'off', // Explicit screenshots/JSON avoid tracing game bytes or distorting timings.
  video: 'off',
  viewport,
  launchOptions: {
    ...(process.env.PLAYWRIGHT_EXECUTABLE_PATH ? { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH } : {}),
    ...(process.env.SIGLUS_WINDOWS_SOFTWARE ? { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } : {}),
  },
})

const percentile = (values: number[], p: number) => {
  const sorted = values.slice().sort((a, b) => a - b)
  return sorted.length ? sorted[Math.ceil(sorted.length * p) - 1] : null
}
const state = (page: Page) => page.evaluate(() => JSON.parse((window as any).__siglusUi || '{}'))

async function prepare(context: BrowserContext, url: URL, namespace: string) {
  if (process.env.SIGLUS_SESSION) await context.addCookies([{ name: 'revaro_session', value: process.env.SIGLUS_SESSION, url: url.origin, secure: url.protocol === 'https:' }])
  if (process.env.SIGLUS_USERNAME && process.env.SIGLUS_PASSWORD) {
    const response = await context.request.post(new URL('/api/auth/login', url.origin).toString(), {
      data: { username: process.env.SIGLUS_USERNAME, password: process.env.SIGLUS_PASSWORD }, headers: { Origin: url.origin },
    })
    expect(response.ok(), 'Acceptance login must succeed').toBe(true)
  }
  let launches = 0
  // No official saves are read/written. Resource cache identity remains the real
  // immutable game/version, while every playthrough gets fresh test save state.
  await context.route(`${url.origin}${url.pathname}/index`, async route => {
    const response = await route.fetch()
    if (!response.ok()) return route.fulfill({ response })
    const meta = await response.json()
    if (localAssets) {
      const config = meta.entry?.toLowerCase() === 'scene.chs' ? 'gameexe.chs' : 'gameexe.dat'
      const find = (path: string) => meta.entries.find((f: any) => f.path.toLowerCase() === path.toLowerCase())
      meta.startup = [config, meta.entry].map(find).filter(Boolean).map((f: any) => f.path)
      const profiles = JSON.parse(await readFile(resolve(root, 'crates/revaro-server/src/modules/luneri/siglus-startup.json'), 'utf8'))
      const profile = profiles.find((p: any) => p.entry_sha256 === find(meta.entry)?.runtime?.sha256 && p.config_sha256 === find(config)?.runtime?.sha256)
      let bytes = 0
      meta.startup_scene = (profile?.paths || []).map(find).filter((f: any) => {
        if (!f || f.size > 8 * 1024 * 1024 || bytes + f.size > 8 * 1024 * 1024) return false
        bytes += f.size; return true
      }).slice(0, 64).map((f: any) => f.path)
    }
    if (process.env.SIGLUS_EXPECT_RUNTIME_ONLY) {
      expect(meta.runtime_only).toBe(true)
      expect(meta.archive).toBeNull()
      expect(meta.entries.length).toBeGreaterThan(0)
      expect(meta.entries.every((entry: any) => entry.direct && !entry.fallback && entry.url.includes('/runtime/'))).toBe(true)
    }
    Object.assign(meta, { cloud_saves: false, save_api: null, save_space: `${namespace}-${++launches}` })
    meta.legacy_save_space = meta.save_space
    await route.fulfill({ response, json: meta })
  })
  if (localAssets) {
    // Exercise this checkout against an existing authorized resource endpoint;
    // this only substitutes responses inside the test browser, never deploys.
    await context.route('**/galgame/siglus/**', async route => {
      const relative = new URL(route.request().url()).pathname.split('/galgame/siglus/')[1]
      if (!relative || relative.includes('..')) return route.continue()
      const path = resolve(root, 'crates/revaro-web/static/galgame/siglus', relative)
      const contentType = relative.endsWith('.wasm') ? 'application/wasm' : relative.endsWith('.js') ? 'text/javascript' : undefined
      await route.fulfill({ path, headers: { 'Cross-Origin-Embedder-Policy': 'require-corp', 'Cross-Origin-Resource-Policy': 'same-origin', 'Cross-Origin-Opener-Policy': 'same-origin' }, ...(contentType ? { contentType } : {}) })
    })
  }
  await context.addInitScript(software => {
    ;(window as any).__siglusProbeUi = true
    if (software) {
      Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
      const getContext = HTMLCanvasElement.prototype.getContext
      HTMLCanvasElement.prototype.getContext = function (type: string, ...args: any[]) {
        return ['webgl2', 'webgpu'].includes(type) ? null : (getContext as any).call(this, type, ...args)
      }
    }
  }, !!process.env.SIGLUS_WINDOWS_SOFTWARE)
}

async function run(page: Page, info: any, url: URL, suffix: string, target?: string) {
  const errors: string[] = [], warnings: string[] = [], archiveRequests: string[] = []
  page.on('request', request => { if (new URL(request.url()).pathname.endsWith('/archive')) archiveRequests.push(request.url()) })
  page.on('pageerror', error => errors.push(error.message))
  page.on('console', message => {
    if (message.type() === 'error') errors.push(message.text())
    if (message.type() === 'warning') warnings.push(message.text())
  })
  await page.goto(url.toString(), { waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => (window as any).__siglusUi || (window as any).siglusProbe?.phase === 'failed', {}, { timeout: 90_000 })
  await expect(page.getByRole('alert')).toBeHidden()
  await expect.poll(async () => (await displayedFrame(page)).visible, { timeout: 30_000 }).toBe(true)
  const firstVisibleScreenshotMs = await page.evaluate(() => performance.now())
  const first = await displayedFrame(page, info.outputPath(`${suffix}-startup.png`))
  expect(first.visible).toBe(true)
  await page.waitForTimeout(2_000) // Same idle opportunity in both modes for optional background storage.
  // The benchmark games either start directly with dialogue or show their
  // original warning/title. Preserve normal input; never jump the VM's PC.
  for (let i = 0; i < 8; i++) {
    await page.keyboard.press('Space'); await page.waitForTimeout(2_000)
  }
  if (!(await state(page)).text) {
    const point = await page.evaluate(() => {
      const canvas = document.querySelector('#siglus-canvas') as HTMLCanvasElement
      const r = canvas.getBoundingClientRect(), scale = Math.min(r.width / canvas.width, r.height / canvas.height)
      return { x: r.x + r.width / 2, y: r.y + (r.height - canvas.height * scale) / 2 + canvas.height * scale * .8 }
    })
    await page.mouse.click(point.x, point.y, { delay: 80 }); await page.waitForTimeout(3_000)
  }
  const scenes: any[] = [], texts = new Set<string>()
  let previous = '', capturedAt = -20, endpoint: string | undefined
  for (let i = 0; i < 160; i++) {
    await page.keyboard.press('Space', { delay: 40 }); await page.waitForTimeout(350)
    const current = await state(page)
    if (process.env.SIGLUS_ASSERT_NO_NAME_MARKERS === '1') {
      expect(`${current.text || ''}\n${current.name || ''}`, 'Name control markers must be expanded before presentation').not.toMatch(/[％＊][Ａ-Ｚ](?:[Ａ-Ｚ])?/)
    }
    if (current.text) texts.add(current.text)
    if (current.status !== previous && current.text && i - capturedAt >= 15 && scenes.length < 4) {
      previous = current.status; capturedAt = i
      await expect.poll(async () => (await displayedFrame(page)).visible, { timeout: 15_000 }).toBe(true)
      const frame = await displayedFrame(page, info.outputPath(`${suffix}-scene-${scenes.length}.png`))
      scenes.push({ step: i, status: current.status, text: current.text, frame })
    }
    const signature = String(current.status).match(/scene=(?:Some\("[^"]*"\)|None) line=-?\d+/)?.[0]
    if (current.waiting && current.text && signature && (target ? signature === target : i >= 69)) {
      endpoint = signature; break
    }
  }
  expect(endpoint, 'Every comparison must reach the same actual script position').toBeTruthy()
  if (target) expect(endpoint).toBe(target)
  expect(texts.size, 'Actual dialogue must advance').toBeGreaterThan(2)
  expect(scenes.length, 'Capture consecutive real game layouts').toBeGreaterThan(2)
  const difference = scenes[0].frame.samples.reduce((sum: number, value: number, i: number) => sum + Math.abs(value - scenes.at(-1).frame.samples[i]), 0) / scenes[0].frame.samples.length
  expect(difference, 'Presented pixels must change while playing').toBeGreaterThan(.1)
  expect(await page.locator('#resource-cache').count()).toBe(0)
  expect(errors).toEqual([])
  const result = await page.evaluate(() => ({ diagnostics: (window as any).siglusDiagnostics?.(), resources: (window as any).siglusResourceState?.(),
    jspiSupported: typeof (WebAssembly as any).Suspending === 'function' && typeof (WebAssembly as any).promising === 'function' }))
  expect(result.resources?.tuning).toBe(new URL(page.url()).searchParams.get('tuning') !== 'off')
  expect(result.resources?.asyncVfs).toBe(result.jspiSupported && new URL(page.url()).searchParams.get('async') === 'on')
  expect(result.diagnostics?.totals?.['first-frame']?.count).toBeGreaterThan(0)
  expect(result.resources?.disabled, 'Normal acceptance must exercise the acceleration layer').toBe(false)
  if (!process.env.SIGLUS_ACCEPTANCE_CACHE_OFF) {
    const cache = result.diagnostics.cache
    expect(cache.cacheWrites + cache.workerHits + cache.blockMemoryHits + cache.blockPersistentHits, 'Cache must actually store or reuse validated data').toBeGreaterThan(0)
  }
  if (process.env.SIGLUS_EXPECT_RUNTIME_ONLY) expect(archiveRequests).toEqual([])
  await writeFile(info.outputPath(`${suffix}-performance.json`), JSON.stringify({ ...result, warnings }, null, 2))
  await info.attach(`${suffix}-performance.json`, { path: info.outputPath(`${suffix}-performance.json`), contentType: 'application/json' })
  return { ...result, firstVisibleScreenshotMs, endpoint, scenes, errors, warnings }
}

test('real browser cold/warm startup and consecutive scene comparison', async ({ browser }, info) => {
  test.setTimeout(runs * (compare ? 2 : 1) * 2 * 210_000)
  const results: any[] = []
  // Alternate order between rounds to reduce thermal/network order bias.
  for (let round = 0; round < runs; round++) {
    let endpoint: string | undefined
    const modes = compare ? (round % 2 ? [true, false] : [false, true]) : [defaults || process.env.SIGLUS_TUNING === '1']
    for (const tuning of modes) {
      const url = new URL(sourceUrl!)
      url.searchParams.set('diagnostics', '1')
      if (defaults) url.searchParams.delete('tuning')
      else url.searchParams.set('tuning', tuning ? 'on' : 'off')
      if (process.env.SIGLUS_ACCEPTANCE_CACHE_OFF) {
        url.searchParams.set('cache', 'off'); url.searchParams.set('prefetch', 'off')
      }
      const context = await browser.newContext({ viewport })
      try {
        await prepare(context, url, `siglus-acceptance-${info.testId}-${round}-${tuning}`)
        for (const temperature of ['cold', 'warm']) {
          const page = await context.newPage()
          const suffix = `${tuning ? 'candidate' : 'baseline'}-${round}-${temperature}`
          try {
            const result = await run(page, info, url, suffix, endpoint)
            endpoint ||= result.endpoint
            results.push({ tuning, round, temperature, ...result })
          } catch (error) {
            const failure = await page.evaluate(() => ({ diagnostics: (window as any).siglusDiagnostics?.(), resources: (window as any).siglusResourceState?.(),
              ui: (window as any).__siglusUi, error: document.querySelector('#error')?.textContent })).catch(() => ({}))
            await writeFile(info.outputPath(`${suffix}-failure.json`), JSON.stringify(failure, null, 2))
            await info.attach(`${suffix}-failure.json`, { path: info.outputPath(`${suffix}-failure.json`), contentType: 'application/json' })
            throw error
          } finally { await page.close() }
        }
      } finally { await context.close() }
    }
  }
  const stages = ['first-frame', 'first-compositor-opportunity', 'resource-index', 'runtime-network-wait', 'network-wait', 'runtime-byte-copy',
    'image-decode-main', 'engine-start-inclusive', 'wasm-script-inclusive', 'texture-upload', 'texture-upload-cpu', 'texture-upload-gpu', 'engine-render',
    'upscale-render', 'scene-transition', 'scene-to-compositor-opportunity']
  const groups = [false, true].flatMap(tuning => ['cold', 'warm'].map(temperature => {
    const entries = results.filter(r => r.tuning === tuning && r.temperature === temperature)
    if (!entries.length) return undefined
    return { tuning, temperature, runs: entries.length, endpoints: entries.map(r => r.endpoint),
      firstVisibleScreenshotMs: { p50: percentile(entries.map(r => r.firstVisibleScreenshotMs), .5), p95: percentile(entries.map(r => r.firstVisibleScreenshotMs), .95) },
      stages: Object.fromEntries(stages.map(stage => {
        const values = entries.flatMap(r => r.diagnostics.samples?.[stage] || [])
        return [stage, { samples: values.length, p50: percentile(values, .5), p95: percentile(values, .95), max: values.length ? Math.max(...values) : null }]
      })),
      frameGaps: entries.map(r => ({ p50: r.diagnostics.p50FrameGapMs, p95: r.diagnostics.p95FrameGapMs, p95Stall: r.diagnostics.p95StallMs, longestStall: r.diagnostics.longestStallMs })),
      cache: entries.map(r => r.diagnostics.cache),
    }
  })).filter(Boolean)
  const summary = { viewport, host: { platform: process.platform, arch: process.arch }, browserVersion: browser.version(), source: new URL(sourceUrl!).pathname, localAssets, software: !!process.env.SIGLUS_WINDOWS_SOFTWARE,
    notes: 'Cold = fresh isolated browser context (not a cold server/CDN/OS cache); warm = same context and persistent resource cache, fresh isolated test saves. Browser HTTP cache is disabled by Playwright response substitution; validate normal HTTP caching separately during manual Edge play. WASM timing includes nested I/O/decode. GPU queries may be unavailable. Compositor opportunity is not physical scanout. Screenshot timings are sampled upper bounds. p95 needs enough samples; no performance pass threshold is inferred.',
    groups, results }
  await writeFile(info.outputPath('siglus-performance-summary.json'), JSON.stringify(summary, null, 2))
  await info.attach('siglus-performance-summary.json', { body: JSON.stringify(summary, null, 2), contentType: 'application/json' })
  console.log(JSON.stringify({ source: summary.source, groups }))
})
