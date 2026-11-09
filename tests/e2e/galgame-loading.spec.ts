import { test, expect } from '@playwright/test'
import { readFileSync } from 'node:fs'

const archive = readFileSync(new URL('./fixtures/galgame-index.zip', import.meta.url))
const isolation = { 'Cross-Origin-Opener-Policy': 'same-origin', 'Cross-Origin-Embedder-Policy': 'require-corp' }

for (const query of ['', '?loadMode=eager']) {
  test(`Kirikiri mounts ZIP using only Range requests ${query}`, async ({ page }) => {
    const html = await page.request.get('/galgame/kirikiri2/index.html')
    expect(html.ok()).toBeTruthy()
    await page.route('**/g/loading-check?*', async route => route.fulfill({ body: await html.body(), contentType: 'text/html', headers: isolation }))
    await page.route('**/g/loading-check', async route => route.fulfill({ body: await html.body(), contentType: 'text/html', headers: isolation }))
    await page.route('**/g/loading-check/manifest', route => route.fulfill({ json: {
      name: 'Loading check', engine: 'kirikiri2', entry: 'data.xp3', archive: '/g/loading-check/archive', save_space: 'loading-check',
    } }))
    const reads: string[] = []
    await page.route('**/g/loading-check/archive', route => {
      if (route.request().method() === 'HEAD') return route.fulfill({ headers: { 'Accept-Ranges': 'bytes', 'Content-Length': String(archive.length) } })
      const range = route.request().headers().range || ''
      reads.push(range)
      const match = /^bytes=(\d+)-(\d+)$/.exec(range)
      if (!match) return route.fulfill({ status: 400, body: 'Range required' })
      const start = Number(match[1]), end = Number(match[2])
      return route.fulfill({ status: 206, body: archive.subarray(start, end + 1), headers: { 'Content-Range': `bytes ${start}-${end}/${archive.length}` } })
    })
    await page.route('**/galgame/kirikiri2/index.js', route => route.fulfill({ contentType: 'text/javascript', body: '' }))
    await page.goto(`/g/loading-check${query}`)
    await expect.poll(() => page.evaluate(() => (window as any).Module?._startupXp3Path)).toBe('/data.xp3')
    expect(reads.length).toBeGreaterThan(0)
    expect(reads.every(range => range.startsWith('bytes='))).toBeTruthy()
    await expect(page.locator('#error-overlay')).not.toHaveClass(/visible/)
  })
}

test('Kirikiri starts crossing-block reads together and reuses them', async ({ page }) => {
  await page.goto('/')
  await page.addScriptTag({ url: '/galgame/kirikiri2/vlfs.js' })
  const result = await page.evaluate(async () => {
    const fs = (window as any).VLFS
    const entry = fs.registerBlobFile('/test.xp3', new Blob([new Uint8Array(1024 * 1024).fill(73)]))
    const original = fs._readSource.bind(fs)
    const gates: (() => void)[] = []
    let calls = 0
    fs._readSource = async (...args: any[]) => {
      calls++
      await new Promise<void>(resolve => gates.push(resolve))
      return original(...args)
    }
    const fd = fs.open('/test.xp3', 0)
    fs.seek(fd, 128 * 1024, 0)
    const pending = fs.read(fd, 400 * 1024)
    // All three source calls must start before any response is released.
    const parallel = gates.length
    fs._readSource = original
    gates.forEach(resolve => resolve())
    const bytes = await pending
    fs.seek(fd, 128 * 1024, 0)
    const cached = fs.readCached(fd, bytes.length)
    return { parallel, calls, size: bytes.length, correct: bytes.every((v: number) => v === 73), cached: cached?.length, id: entry.id }
  })
  expect(result).toMatchObject({ parallel: 3, calls: 3, size: 409600, correct: true, cached: 409600 })
})

test('Kirikiri runtime ranges use object offsets and reject mismatched validators', async ({ page }) => {
  await page.goto('/')
  await page.addScriptTag({ url: '/galgame/kirikiri2/vlfs.js' })
  const object = 'a'.repeat(64), requests: string[] = []
  let bad = false
  await page.route('**/runtime-object', route => {
    requests.push(route.request().headers().range)
    expect(route.request().headers()['if-match']).toBe(`"${object}"`)
    return route.fulfill({ status: 206, headers: { 'content-range': 'bytes 3-5/9', etag: bad ? '"bad"' : `"${object}"` }, body: 'abc' })
  })
  const result = await page.evaluate(async object => {
    const fs = (window as any).VLFS
    const entry = fs.registerRuntime('/a.xp3', { runtime: { url: '/runtime-object', object, offset: 3, size: 3, total: 9 } })
    return new TextDecoder().decode(await fs._readSource(entry, 0, 3))
  }, object)
  expect(result).toBe('abc')
  expect(requests).toEqual(['bytes=3-5'])
  bad = true
  expect(await page.evaluate(async object => {
    const fs = (window as any).VLFS
    const entry = fs.registerRuntime('/a.xp3', { runtime: { url: '/runtime-object', object, offset: 3, size: 3, total: 9 } })
    try { await fs._readSource(entry, 0, 3); return false } catch { return true }
  }, object)).toBe(true)
})

test('Siglus prefetches a script-referenced image off-thread and serves it without synchronous I/O', async ({ page }) => {
  await page.addInitScript(() => {
    const NativeWorker = Worker
    window.Worker = class extends NativeWorker {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options)
        this.addEventListener('message', event => {
          if (event.data.bytes) (window as any).__prefetched = true
        })
      }
    }
  })
  const html = await page.request.get('/galgame/siglus/index.html')
  await page.route('**/g/read-ahead', async route => route.fulfill({ body: await html.body(), contentType: 'text/html' }))
  await page.route('**/galgame/siglus/renderer.js', route => route.fulfill({ contentType: 'text/javascript', body: "export async function selectRenderer() { return { backend: 'gl' } }" }))
  await page.route('**/g/read-ahead/index', route => route.fulfill({ json: {
    entry: 'Scene.pck', save_space: 'read-ahead', entries: ['g00/a.g00', 'g00/b.g00'].map((path, i) => ({ path, offset: i * 3, packed: 3, size: 3, method: 0, crc: 0x352441c2 })),
  } }))
  const ranges: string[] = []
  await page.route('**/g/read-ahead/archive', route => {
    ranges.push(route.request().headers().range)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${route.request().headers().range.slice(6)}/6` }, body: 'abc' })
  })
  await page.route('**/galgame/siglus/pkg/game_launcher.js', route => route.fulfill({ contentType: 'text/javascript', body: `
    export default async function init() {}
    export function start_siglus_from_directory() { globalThis.siglusReadFile('g00/a.g00'); globalThis.__revaroPresent(); globalThis.siglusPrefetchResources(JSON.stringify({scene:'test',paths:['g00/b.g00'],urgent:false})); }
  ` }))
  await page.goto('/g/read-ahead')
  await expect.poll(() => page.evaluate(() => (window as any).__prefetched)).toBe(true)
  expect(ranges).toEqual(['bytes=0-2', 'bytes=3-5'])
  expect(await page.evaluate(() => new TextDecoder().decode((window as any).siglusReadFile('g00/b.g00')))).toBe('abc')
  expect(ranges).toEqual(['bytes=0-2', 'bytes=3-5'])
  await expect(page.locator('#error')).toBeHidden()
})
