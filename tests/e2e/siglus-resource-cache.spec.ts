import { test, expect } from '@playwright/test'
import { deflateRawSync } from 'node:zlib'
async function harness(page: any) {
  await page.route('**/resource-pipeline-check', (route: any) => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Resource pipeline</title>' }))
  await page.goto('/resource-pipeline-check')
  await page.evaluate(() => {
    const worker = new Worker('/galgame/siglus/resource-worker.js'), calls = new Map()
    let id = 0
    worker.onmessage = ({ data }) => { calls.get(data.id)?.(data); calls.delete(data.id) }
    ;(window as any).resourceCall = (task: any) => new Promise(resolve => { const next = ++id; calls.set(next, resolve); worker.postMessage({ ...task, id: next }) })
    ;(window as any).cancelResource = () => worker.postMessage({ type: 'cancel', id })
  })
}
const call = (page: any, task: any) => page.evaluate((task: any) => (window as any).resourceCall(task), task)
function crc(bytes: Buffer) {
  let crc = -1
  for (const byte of bytes) { crc ^= byte; for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0) }
  return (crc ^ -1) >>> 0
}

test('persistent resources isolate versions and intervals, validate CRC, and recover corrupt cache', async ({ page }) => {
  await harness(page)
  let requests = 0, wrongRange = false
  await page.route('**/resource-bytes', route => {
    requests++
    const [first, last] = route.request().headers().range.slice(6).split('-').map(Number)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${wrongRange ? first + 1 : first}-${last}/6` }, body: Buffer.from('abcdef').subarray(first, last + 1) })
  })
  const task = { url: new URL('/resource-bytes', page.url()).href, offset: 0, packed: 3, size: 3, method: 0, crc: crc(Buffer.from('abc')), identity: 'a', total: 6 }
  await call(page, { type: 'configure', game: 'cache-test', version: 'one' })
  expect((await call(page, task)).source).toBe('network')
  expect((await call(page, task)).source).toBe('persistent')
  expect(requests).toBe(1)
  expect((await call(page, { ...task, offset: 3, crc: crc(Buffer.from('def')), identity: 'b' })).source).toBe('network')
  await page.evaluate(async () => {
    const cache = await caches.open('revaro-siglus-resources-v1')
    for (const key of await cache.keys()) if (!key.url.endsWith('/catalog')) await cache.put(key, new Response('bad'))
  })
  expect((await call(page, task)).source).toBe('network')
  await call(page, { type: 'configure', game: 'cache-test', version: 'two' })
  wrongRange = true
  expect((await call(page, task)).error).toContain('Content-Range')
  wrongRange = false
  expect((await call(page, { ...task, crc: 0 })).error).toContain('CRC')
  expect((await call(page, task)).source).toBe('network')
})

test('bounded LRU evicts old resources; disabled storage still reads network', async ({ page }) => {
  await harness(page)
  await page.route('**/resource-lru', route => route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }))
  const task = { url: new URL('/resource-lru', page.url()).href, offset: 0, packed: 3, size: 3, method: 0, total: 3 }
  await call(page, { type: 'configure', game: 'lru-test', version: 'one', limit: 6 })
  for (const identity of ['a', 'b', 'c']) expect((await call(page, { ...task, identity })).source).toBe('network')
  expect((await call(page, { ...task, identity: 'c' })).source).toBe('persistent')
  expect((await call(page, { ...task, identity: 'a' })).source).toBe('network')
  expect((await call(page, { type: 'stats' })).stats.bytes).toBeLessThanOrEqual(6)
  await call(page, { type: 'configure', game: 'disabled', version: 'one', cacheEnabled: false })
  expect((await call(page, { ...task, identity: 'no-cache' })).source).toBe('network')
  expect((await call(page, { ...task, identity: 'no-cache' })).source).toBe('network')
})

test('interrupted exact Ranges resume verified segments and publish only complete inflated bytes', async ({ page }) => {
  await harness(page)
  const original = Buffer.alloc(600_000)
  // Deterministic incompressible input spans several chunks.
  let value = 13
  for (let i = 0; i < original.length; i++) { value ^= value << 13; value ^= value >>> 17; value ^= value << 5; original[i] = value & 255 }
  const compressed = deflateRawSync(original), requests: number[] = []
  let release!: () => void, reached!: () => void
  const gate = new Promise<void>(resolve => { release = resolve }), ready = new Promise<void>(resolve => { reached = resolve })
  let interrupt = true
  await page.route('**/resume-resource', async route => {
    const [first, last] = route.request().headers().range.slice(6).split('-').map(Number); requests.push(first)
    if (interrupt && first > 0) { reached(); await gate }
    await route.fulfill({ status: 206, headers: { 'content-range': `bytes ${first}-${last}/${compressed.length}`, etag: '"stable"' }, body: compressed.subarray(first, last + 1) }).catch(() => {})
  })
  await call(page, { type: 'configure', game: 'resume', version: 'one' })
  const task = { url: new URL('/resume-resource', page.url()).href, offset: 0, packed: compressed.length, size: original.length, method: 8, crc: crc(original), identity: 'resume', total: compressed.length }
  const pending = call(page, task)
  await ready; await page.evaluate(() => (window as any).cancelResource()); release()
  expect((await pending).cancelled).toBe(true)
  interrupt = false
  const result = await call(page, task)
  expect(result.error).toBeUndefined()
  expect(requests.filter(first => first === 0)).toHaveLength(1)
  expect(Object.values(result.bytes)).toEqual([...original])
  const hit = await call(page, task)
  expect(hit.source).toBe('persistent')
  expect(hit.timings.some((event: any) => event.stage === 'zip-inflate-worker')).toBe(false)
})

test('segmented reads reject changed ETags and never assemble different object versions', async ({ page }) => {
  await harness(page)
  const size = 256 * 1024 + 5
  await page.route('**/changed-resource', route => {
    const [first, last] = route.request().headers().range.slice(6).split('-').map(Number)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${first}-${last}/${size}`, etag: first ? '"changed"' : '"original"' }, body: Buffer.alloc(last - first + 1, 42) })
  })
  await call(page, { type: 'configure', game: 'changed', version: 'one' })
  const task = { url: new URL('/changed-resource', page.url()).href, offset: 0, packed: size, size, method: 0, total: size, identity: 'changed' }
  expect((await call(page, task)).error).toContain('validator changed')
  expect((await call(page, task)).source).toBeUndefined()
})

test('script scheduler starts after presentation, deduplicates aliases and yields to foreground', async ({ page }) => {
  await harness(page)
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve }), requests: string[] = []
  await page.route('**/scheduler/*', async route => {
    requests.push(new URL(route.request().url()).pathname)
    if (requests.length === 1) await gate
    await route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }).catch(() => {})
  })
  await page.evaluate(async () => {
    const { createResourceLoader } = await import(/* @vite-ignore */ '/galgame/siglus/resource-loader.js')
    const files = new Map(), retained = new Map()
    for (const name of ['a', 'b', 'unused']) files.set(`se/${name}.ogg`, { path: `se/${name}.ogg`, offset: 0, packed: 3, size: 3, method: 0, total: 3, url: `/scheduler/${name}` })
    files.set('alias.ogg', files.get('se/a.ogg'))
    ;(window as any).scheduler = createResourceLoader({ files, archiveUrl: '', cache: retained, retain: (file: any, bytes: any) => retained.set(file.path, bytes), perf: { record() {} } })
    ;(window as any).scheduler.configure({})
    ;(window as any).retained = retained
    ;(window as any).hint = () => (window as any).siglusPrefetchResources(JSON.stringify({ scene: 'main', paths: ['alias.ogg', 'se/a.ogg', 'se/b.ogg'] }))
    ;(window as any).__blocked = (window as any).hint()
  })
  expect(requests).toHaveLength(0)
  expect(await page.evaluate(() => (window as any).__blocked)).toBe(false)
  await page.evaluate(() => { (window as any).scheduler.presented(); (window as any).hint() })
  await expect.poll(() => requests.length).toBe(1)
  expect(await page.evaluate(() => (window as any).scheduler.snapshot().active)).toBe(1)
  await page.evaluate(() => (window as any).scheduler.foreground()); release()
  await expect.poll(() => page.evaluate(() => (window as any).retained.size)).toBe(2)
  expect(requests.every(path => !path.includes('unused'))).toBe(true)
  expect(await page.evaluate(() => (window as any).scheduler.snapshot().queued)).toBe(0)
})

test('authorized index remains required and cache never bypasses revocation or save storage', async ({ page }) => {
  const html = await (await page.request.get('/galgame/siglus/index.html')).body()
  await page.route(/\/g\/pipeline-ui(?:\?.*)?$/, route => route.fulfill({ contentType: 'text/html', body: html }))
  await page.route('**/galgame/siglus/renderer.js', route => route.fulfill({ contentType: 'text/javascript', body: "export async function selectRenderer(){return {backend:'gl'}}" }))
  const meta = { entry: 'Scene.pck', game_id: 'index-race', save_space: 'index-race-saves', content_version: 'one', archive_size: 3, cloud_saves: false }
  const entries = [{ path: 'se/a.ogg', offset: 0, packed: 3, size: 3, method: 0, crc: crc(Buffer.from('abc')) }]
  let authorized = true, delayIndex = false, release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/g/pipeline-ui/manifest', route => route.fulfill(authorized ? { json: meta } : { status: 403 }))
  await page.route('**/g/pipeline-ui/index', async route => {
    if (!authorized) return route.fulfill({ status: 403 })
    if (delayIndex) await gate
    await route.fulfill({ json: { ...meta, entries } }).catch(() => {})
  })
  await page.route('**/g/pipeline-ui/archive', route => route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }))
  await page.route('**/galgame/siglus/pkg/game_launcher.js', route => route.fulfill({ contentType: 'text/javascript', body: `
    export default async function init() {}
    export function start_siglus_from_directory() {
      window.__resourceValue = new TextDecoder().decode(globalThis.siglusReadFile('se/a.ogg'));
      globalThis.gameFsWrite('savedata/check.sav',new Uint8Array([7,8,9]));
      globalThis.__revaroPresent();
    }
  ` }))
  await page.goto('/g/pipeline-ui?diagnostics=1&tuning=off')
  await page.waitForFunction(() => (window as any).__resourceValue === 'abc')
  await expect.poll(async () => page.evaluate(async () => {
    await import(/* @vite-ignore */ '/galgame/siglus/resource-cache.js')
    const disk = new (window as any).SiglusResourceCache('index-race', 'one')
    return !!await disk.get('index-v1')
  })).toBe(true)
  delayIndex = true
  await page.reload({ waitUntil: 'domcontentloaded' })
  expect(await page.evaluate(() => (window as any).__resourceValue)).toBeUndefined()
  release()
  await page.waitForFunction(() => (window as any).__resourceValue === 'abc')
  expect(await page.evaluate(() => [...(window as any).siglusReadFile('savedata/check.sav')])).toEqual([7,8,9])
  authorized = false
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('403')
})

test('candidate small blocks share one verified transfer and recover invalid persistent data', async ({ page }) => {
  await harness(page)
  const { createHash } = await import('node:crypto')
  const block = Buffer.from('abcDEF'), object = createHash('sha256').update(block).digest('hex')
  let requests = 0, corrupt = false
  await page.route('**/runtime-small-block', route => {
    requests++
    expect(route.request().headers().range).toBe('bytes=0-5')
    expect(route.request().headers()['if-match']).toBe(`"${object}"`)
    return route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-5/6', etag: `"${object}"` }, body: corrupt ? Buffer.from('broken') : block })
  })
  const task = { url: new URL('/runtime-small-block', page.url()).href, object, offset: 0, packed: 3, size: 3, method: 0, total: 6, crc: crc(Buffer.from('abc')) }
  await call(page, { type: 'configure', cacheEnabled: false })
  const first = await call(page, task)
  expect(Object.values(first.bytes)).toEqual([...Buffer.from('abc')])
  expect(first.source).toBe('network')
  const second = await call(page, { ...task, offset: 3, crc: crc(Buffer.from('DEF')) })
  expect(second.source).toBe('block-memory')
  expect(Object.values(second.bytes)).toEqual([...Buffer.from('DEF')])
  expect(requests).toBe(1)
  await call(page, { type: 'configure', game: 'blocks', version: 'one' })
  expect((await call(page, task)).source).toBe('network')
  await call(page, { type: 'configure', game: 'blocks', version: 'one' })
  expect((await call(page, task)).source).toBe('block-persistent')
  expect(requests).toBe(2)
  await page.evaluate(async () => {
    const disk = await caches.open('revaro-siglus-resources-v1')
    for (const key of await disk.keys()) if (!key.url.endsWith('/catalog')) await disk.put(key, new Response('broken'))
  })
  await call(page, { type: 'configure', game: 'blocks', version: 'one' })
  expect((await call(page, task)).source).toBe('network')
  await call(page, { type: 'configure', cacheEnabled: false })
  corrupt = true
  expect((await call(page, task)).error).toContain('SHA-256')
  corrupt = false
  expect((await call(page, task)).source).toBe('network')
})

test('candidate startup plan yields to live script and never requeues a cancelled old scene', async ({ page }) => {
  await page.route('**/candidate-scheduler?*', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html>' }))
  const requested: string[] = []
  let release!: () => void
  const gate = new Promise<void>(resolve => { release = resolve })
  await page.route('**/candidate-resource/*', async route => {
    const name = new URL(route.request().url()).pathname.split('/').pop()!
    requested.push(name)
    if (name === 'live') await gate
    await route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }).catch(() => {})
  })
  await page.goto('/candidate-scheduler?cache=off')
  await page.evaluate(async () => {
    const { createResourceLoader } = await import(/* @vite-ignore */ '/galgame/siglus/resource-loader.js')
    const files = new Map(), retained = new Map()
    for (const path of ['boot', 'live', 'new']) files.set(path, { path, size: 3, packed: 3, offset: 0, method: 0, total: 3, url: `/candidate-resource/${path}` })
    ;(window as any).loader = createResourceLoader({ files, cache: retained, archiveUrl: '', retain: (file: any, bytes: any) => retained.set(file.path, bytes), perf: { record() {} } })
    ;(window as any).retained = retained
    ;(window as any).loader.configure({ startup_scene: ['boot', 'boot'] })
    ;(window as any).loader.presented()
    ;(window as any).siglusPrefetchResources(JSON.stringify({ scene: 'first', pc: 5, paths: ['live', 'live'] }))
  })
  await expect.poll(() => requested).toEqual(['live'])
  await page.evaluate(() => (window as any).siglusPrefetchResources(JSON.stringify({ scene: 'second', pc: 8, paths: ['new'] })))
  release()
  await expect.poll(() => page.evaluate(() => (window as any).retained.has('new'))).toBe(true)
  expect(requested).toEqual(['live', 'new'])
  expect(await page.evaluate(() => (window as any).loader.snapshot().queued)).toBe(0)
})
