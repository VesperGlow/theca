import { test, expect } from '@playwright/test'

test('resource worker reads binary ranges, inflates and rejects corrupt bytes', async ({ page }) => {
  const asset = await page.request.get('/galgame/siglus/resource-worker.js')
  expect(asset.status()).toBe(200)
  expect(asset.headers()['content-type']).toContain('javascript')
  await page.route('**/siglus-resource-check', route => route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>Resource worker verification</title>' }))
  const ranges: string[] = []
  await page.route('**/prefetch-archive?*', route => {
    ranges.push(route.request().headers().range)
    const deflated = route.request().url().includes('deflate')
    return route.fulfill({ status: 206, headers: { 'content-range': `bytes 7-${deflated ? 11 : 9}/100` }, contentType: 'application/zip', body: deflated ? Buffer.from([75, 76, 74, 6, 0]) : Buffer.from('abc') })
  })
  await page.goto('/siglus-resource-check')
  const results = await page.evaluate(async () => {
    const worker = new Worker('/galgame/siglus/resource-worker.js')
    try {
      const results = []
      for (const task of [
        { id: 1, method: 0, packed: 3, crc: 0x352441c2 },
        { id: 2, method: 8, packed: 5, crc: 0x352441c2 },
        { id: 3, method: 0, packed: 3, crc: 0 },
        { id: 4, method: 0, packed: 3, crc: null },
      ]) {
        results.push(await new Promise(resolve => {
          worker.onmessage = ({ data }) => resolve({ id: data.id, error: data.error, text: data.bytes ? new TextDecoder().decode(data.bytes) : undefined })
          worker.postMessage({ ...task, offset: 7, size: 3, url: new URL(`/prefetch-archive?${task.method === 8 ? 'deflate' : 'store'}`, location.href).href })
        }))
      }
      return results
    } finally { worker.terminate() }
  })
  expect(results).toEqual([{ id: 1, error: undefined, text: 'abc' }, { id: 2, error: undefined, text: 'abc' }, { id: 3, error: 'Background resource size/CRC mismatch', text: undefined }, { id: 4, error: undefined, text: 'abc' }])
  expect(ranges).toEqual(['bytes=7-9', 'bytes=7-11', 'bytes=7-9', 'bytes=7-9'])
})

test('isolated acceptance responses allow a real Worker to initialize', async ({ page }) => {
  const policy = { 'Cross-Origin-Opener-Policy': 'same-origin', 'Cross-Origin-Embedder-Policy': 'require-corp', 'Cross-Origin-Resource-Policy': 'same-origin' }
  await page.route('**/isolated-worker-check', route => route.fulfill({ contentType: 'text/html', headers: policy, body: '<!doctype html>' }))
  const { resolve } = await import('node:path')
  const { fileURLToPath } = await import('node:url')
  const root = fileURLToPath(new URL('../..', import.meta.url))
  await page.route('**/galgame/siglus/**', route => {
    const path = new URL(route.request().url()).pathname.split('/galgame/siglus/')[1]
    return route.fulfill({ path: resolve(root, 'crates/revaro-web/static/galgame/siglus', path), headers: policy, contentType: 'text/javascript' })
  })
  await page.goto('/isolated-worker-check')
  const result = await page.evaluate(async () => {
    const worker = new Worker('/galgame/siglus/resource-worker.js')
    try {
      return await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(Error('Worker did not initialize')), 5000)
        worker.onerror = event => { clearTimeout(timer); reject(Error(event.message || 'Worker failed')) }
        worker.onmessage = ({ data }) => { clearTimeout(timer); resolve({ isolated: crossOriginIsolated, ...data }) }
        worker.postMessage({ type: 'configure', id: 1, cacheEnabled: false })
      })
    } finally { worker.terminate() }
  })
  expect(result).toEqual({ isolated: true, id: 1, stats: undefined })
})
