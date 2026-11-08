import { test, expect } from '@playwright/test'
import { deflateRawSync } from 'node:zlib'

async function harness(page: any) {
  await page.route('**/resource-pipeline-check', (route: any) => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Resource pipeline</title>' }))
  await page.goto('/resource-pipeline-check')
  await page.evaluate(() => {
    const worker = new Worker('/galgame/siglus/resource-worker.js')
    let id = 0
    const calls = new Map()
    worker.onmessage = ({ data }) => { calls.get(data.id)?.(data); calls.delete(data.id) }
    ;(window as any).resourceCall = (task: any) => new Promise(resolve => { const next = ++id; calls.set(next, resolve); worker.postMessage({ ...task, id: next }) })
    ;(window as any).cancelResource = (id: number) => worker.postMessage({ type: 'cancel', id })
  })
}
const call = (page: any, task: any) => page.evaluate((task: any) => (window as any).resourceCall(task), task)
function crc(bytes: Buffer) {
  let crc = -1
  for (const byte of bytes) { crc ^= byte; for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0) }
  return (crc ^ -1) >>> 0
}

test('persistent resources share neither versions nor Range intervals, and bad ranges never publish', async ({ page }) => {
  await harness(page)
  let requests = 0, wrongRange = false, corrupt = false
  await page.route('**/resource-bytes', route => {
    requests++
    const [start, end] = route.request().headers().range.slice(6).split('-').map(Number)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${wrongRange ? start + 1 : start}-${end}/6`, etag: '"v1"' }, body: corrupt ? 'bad' : Buffer.from('abcdef').subarray(start, end + 1) })
  })
  const task = { url: new URL('/resource-bytes', page.url()).href, offset: 0, packed: 3, size: 3, method: 0, crc: crc(Buffer.from('abc')), identity: 'a', total: 6 }
  expect((await call(page, { type: 'configure', game: 'cache-test', version: 'one' })).stats.available).toBe(true)
  expect((await call(page, task)).source).toBe('network')
  expect((await call(page, task)).source).toBe('persistent')
  expect(requests).toBe(1)
  const next = { ...task, offset: 3, crc: crc(Buffer.from('def')), identity: 'b' }
  expect((await call(page, next)).source).toBe('network')
  expect(requests).toBe(2)
  await call(page, { type: 'configure', game: 'cache-test', version: 'two' })
  wrongRange = true
  expect((await call(page, task)).error).toContain('Content-Range')
  await page.route('**/resource-bytes', route => route.fulfill({ status: 206, body: 'abc' }))
  expect((await call(page, task)).error).toContain('Content-Range')
  await page.unroute('**/resource-bytes')
  await page.route('**/resource-bytes', route => { requests++; return route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/6' }, body: corrupt ? 'bad' : 'abc' }) })
  wrongRange = false; corrupt = true
  expect((await call(page, task)).error).toContain('CRC')
  corrupt = false
  expect((await call(page, task)).source).toBe('network')
  await call(page, { type: 'clear' })
  expect((await call(page, task)).source).toBe('network')
})

test('bounded LRU evicts old resources and unavailable Cache API preserves network reads', async ({ page }) => {
  await harness(page)
  await page.route('**/resource-lru', route => route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }))
  const task = { url: new URL('/resource-lru', page.url()).href, offset: 0, packed: 3, size: 3, method: 0, crc: crc(Buffer.from('abc')), total: 3 }
  await call(page, { type: 'configure', game: 'lru-test', version: 'one', limit: 6 })
  for (const identity of ['a', 'b', 'c']) expect((await call(page, { ...task, identity })).stored).toBe(true)
  expect((await call(page, { ...task, identity: 'c' })).source).toBe('persistent')
  expect((await call(page, { ...task, identity: 'a' })).source).toBe('network')
  expect((await call(page, { type: 'stats' })).stats.bytes).toBeLessThanOrEqual(6)
  await page.route('**/galgame/siglus/resource-cache.js', route => route.fulfill({ contentType: 'text/javascript', body: 'self.SiglusResourceCache = class { ready=Promise.resolve(); stats(){return {available:false}}; get(){return null}; put(){return false} }' }))
  await harness(page)
  expect((await call(page, { type: 'configure', game: 'unavailable', version: 'one' })).stats.available).toBe(false)
  expect((await call(page, { ...task, identity: 'fallback' })).source).toBe('network')
})

test('full-game cache streams ZIP inflation, validates its final CRC and supports cancellation', async ({ page }) => {
  await harness(page)
  const original = Buffer.alloc(2 * 1024 * 1024, 73), compressed = deflateRawSync(original)
  await page.route('**/resource-stream', route => {
    const [start, end] = route.request().headers().range.slice(6).split('-').map(Number)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${start}-${end}/${compressed.length}`, etag: '"stream"' }, body: compressed.subarray(start, end + 1) })
  })
  await call(page, { type: 'configure', game: 'stream-test', version: 'one' })
  const task = { url: new URL('/resource-stream', page.url()).href, offset: 0, packed: compressed.length, size: original.length, method: 8, total: compressed.length, identity: 'stream', diskOnly: true }
  expect((await call(page, { ...task, crc: 0 })).stored).toBe(false)
  expect((await call(page, { ...task, crc: crc(original) })).stored).toBe(true)
  const read = await call(page, { ...task, crc: crc(original), diskOnly: false })
  expect(read.source).toBe('persistent')
  expect(Object.keys(read.bytes)).toHaveLength(original.length)
  let started!: () => void
  const ready = new Promise<void>(resolve => { started = resolve })
  await page.route('**/resource-cancel', async route => {
    started(); await new Promise(resolve => setTimeout(resolve, 100))
    await route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }).catch(() => {})
  })
  const pending = call(page, { url: new URL('/resource-cancel', page.url()).href, offset: 0, packed: 3, size: 3, total: 3, method: 0, identity: 'cancel' })
  await ready
  // Calls: configure, corrupt stream, valid stream, read, canceled request.
  await page.evaluate(() => (window as any).cancelResource(5))
  expect((await pending).cancelled).toBe(true)
})

test('Worker uses the shipped G00 decoder and transfers original cut metadata', async ({ page }) => {
  await harness(page)
  // Type-0 G00, one BGR literal; the existing decoder produces opaque RGBA.
  const image = Buffer.from([0, 1, 0, 1, 0, 12, 0, 0, 0, 4, 0, 0, 0, 1, 10, 20, 30])
  await page.route('**/resource-image', route => route.fulfill({ status: 206, headers: { 'content-range': `bytes 0-${image.length - 1}/${image.length}` }, body: image }))
  const result = await call(page, { url: new URL('/resource-image', page.url()).href, offset: 0, packed: image.length, size: image.length, method: 0, total: image.length, decode: true, extension: 'g00' })
  expect(result.error).toBeUndefined()
  expect(result.timings.find((event: any) => event.stage === 'image-decode-worker')?.error).toBeUndefined()
  expect(result.album.frames[0]).toMatchObject({ width: 1, height: 1, centerX: 0, centerY: 0, originalWidth: 1, originalHeight: 1 })
  expect(Object.values(result.album.frames[0].rgba)).toEqual([30, 20, 10, 255])
})

test('segmented Range reads reject changed validators without publishing mixed bytes', async ({ page }) => {
  await harness(page)
  const size = 4 * 1024 * 1024 + 5
  let changed = true
  await page.route('**/resource-segments', route => {
    const [first, last] = route.request().headers().range.slice(6).split('-').map(Number)
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes ${first}-${last}/${size}`, etag: changed && first > 0 ? '"changed"' : '"same"' }, body: Buffer.alloc(last - first + 1, 42) })
  })
  await call(page, { type: 'configure', game: 'segments', version: 'one' })
  const task = { url: new URL('/resource-segments', page.url()).href, offset: 0, packed: size, size, method: 0, total: size, identity: 'segments' }
  expect((await call(page, task)).error).toContain('changed')
  expect((await call(page, { type: 'stats' })).stats.bytes).toBe(0)
  changed = false
  const result = await call(page, { ...task, diskOnly: true })
  expect(result.stored).toBe(true)
})

test('player uses script hints, reuses its index, offers full caching and preserves save storage', async ({ page }) => {
  const html = await (await page.request.get('/galgame/siglus/index.html')).body()
  await page.route(/\/g\/pipeline-ui(?:\?.*)?$/, route => route.fulfill({ contentType: 'text/html', body: html }))
  await page.route('**/galgame/siglus/renderer.js', route => route.fulfill({ contentType: 'text/javascript', body: "export async function selectRenderer(){return {backend:'gl'}}" }))
  const entries = ['g00/a.g00', 'g00/unreferenced.g00'].map((path, i) => ({ path, offset: i * 3, packed: 3, size: 3, method: 0, crc: crc(Buffer.from('abc')) }))
  const meta = { entry: 'Scene.pck', game_id: 'ui-cache', save_space: 'resource-ui-saves', content_version: 'one', archive_size: 6, cloud_saves: false }
  let indexes = 0, ranges: string[] = [], authorized = true
  await page.route('**/g/pipeline-ui/manifest', route => authorized ? route.fulfill({ json: meta }) : route.fulfill({ status: 403, body: 'revoked' }))
  await page.route('**/g/pipeline-ui/index', route => { indexes++; return route.fulfill({ json: { ...meta, entries } }) })
  await page.route('**/g/pipeline-ui/archive', route => {
    const range = route.request().headers().range; ranges.push(range)
    return route.fulfill({ status: 206, headers: { 'content-range': `${range.replace('=', ' ')}/6` }, body: 'abc' })
  })
  await page.route('**/galgame/siglus/pkg/game_launcher.js', route => route.fulfill({ contentType: 'text/javascript', body: `
    export default async function init() {}
    export function siglus_wasm_decode_image() { return {byteLength:4,frames:[{width:1,height:1,centerX:0,centerY:0,originalWidth:1,originalHeight:1,rgba:new Uint8Array([1,2,3,255])}]}; }
    export async function start_siglus_from_directory() {
      const hint = JSON.stringify({scene:'actual-script',paths:['g00/a.g00'],urgent:true});
      while (globalThis.siglusPrefetchResources(hint)) await new Promise(resolve=>setTimeout(resolve,10));
      window.__resourceValue = new TextDecoder().decode(globalThis.siglusReadFile('g00/a.g00'));
      globalThis.gameFsWrite('savedata/check.sav',new Uint8Array([7,8,9]));
    }
  ` }))
  await page.goto('/g/pipeline-ui?diagnostics=1')
  await page.waitForFunction(() => (window as any).__resourceValue === 'abc')
  expect(ranges).toEqual(['bytes=0-2'])
  expect(await page.evaluate(() => (window as any).siglusDiagnostics().totals['sync-network-fallback'])).toBeUndefined()
  await page.reload()
  await page.waitForFunction(() => (window as any).__resourceValue === 'abc')
  expect(indexes).toBe(1)
  expect(ranges).toEqual(['bytes=0-2'])
  await page.locator('#resource-cache summary').click()
  await page.getByRole('button', { name: '缓存完整游戏', exact: true }).click()
  await expect(page.locator('#resource-cache [role=status]')).toHaveText('游戏资源已完整缓存')
  expect(ranges).toEqual(['bytes=0-2', 'bytes=3-5'])
  await page.getByRole('button', { name: '清理资源缓存', exact: true }).click()
  await expect(page.locator('#resource-cache [role=status]')).toHaveText('游戏资源缓存已清理')
  expect(await page.evaluate(() => Array.from((window as any).siglusReadFile('savedata/check.sav')))).toEqual([7,8,9])
  authorized = false
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('403')
})

test('script scheduler deduplicates aliases and survives short system farcalls while limiting concurrency', async ({ page }) => {
  await harness(page)
  let active = 0, peak = 0
  const requests: string[] = []
  await page.route('**/scheduler/*', async route => {
    requests.push(new URL(route.request().url()).pathname)
    active++; peak = Math.max(peak, active)
    await new Promise(resolve => setTimeout(resolve, 100))
    active--
    await route.fulfill({ status: 206, headers: { 'content-range': 'bytes 0-2/3' }, body: 'abc' }).catch(() => {})
  })
  await page.evaluate(async () => {
    const { createResourceLoader } = await import(/* @vite-ignore */ '/galgame/siglus/resource-loader.js')
    const files = new Map(), retained = new Map()
    for (const name of ['a', 'b', 'c', 'unused']) {
      const file = { path: `se/${name}.ogg`, offset: 0, packed: 3, size: 3, total: 3, method: 0, url: `/scheduler/${name}` }
      files.set(file.path, file)
    }
    files.set('alias.ogg', files.get('se/a.ogg'))
    ;(window as any).scheduler = createResourceLoader({ files, archiveUrl: '', cache: retained, retain: (file: any, bytes: any) => retained.set(file.path, bytes), perf: { record() {} } })
    ;(window as any).retained = retained
    ;(window as any).hint = (scene: string, paths: string[]) => (window as any).siglusPrefetchResources(JSON.stringify({ scene, paths }))
    ;(window as any).hint('main', ['alias.ogg', 'se/a.ogg', 'se/b.ogg', 'se/c.ogg'])
  })
  await expect.poll(() => requests.length).toBe(2)
  await page.evaluate(() => { (window as any).hint('system', []); (window as any).hint('main', ['se/a.ogg', 'se/b.ogg', 'se/c.ogg']) })
  await expect.poll(() => page.evaluate(() => (window as any).retained.size)).toBe(3)
  expect(requests.sort()).toEqual(['/scheduler/a', '/scheduler/b', '/scheduler/c'])
  expect(peak).toBe(2)
  expect(await page.evaluate(() => (window as any).scheduler.snapshot().decodedBytes)).toBe(0)
})
