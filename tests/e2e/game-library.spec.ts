import { test, expect, type Page } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { login, uploadFixture } from './helpers'

const root = '00000000-0000-0000-0000-000000000000'
const archive = readFileSync(new URL('./fixtures/galgame-index.zip', import.meta.url))
const cover = readFileSync(new URL('../../crates/revaro-web/static/apple-touch-icon.png', import.meta.url))
async function library(page: Page) {
  const navigation = page.getByRole('navigation', { name: (page.viewportSize()?.width || 1280) <= 850 ? '移动端导航' : '主导航', exact: true })
  await navigation.getByLabel('内容库', { exact: true }).click()
  await navigation.getByRole('link', { name: 'Galgame', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Galgame', exact: true })).toBeVisible()
}

for (const width of [1280, 390]) {
  test(`game library ZIP lifecycle, search and layout at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const errors: string[] = []
    page.on('pageerror', e => errors.push(e.message))
    await login(page)
    const filename = `library-${width}-${Date.now()}.zip`
    const file = await uploadFixture(page, root, filename, 'application/zip', archive)
    await library(page)
    await page.getByRole('button', { name: '添加游戏', exact: true }).first().click()
    const dialog = page.getByRole('dialog', { name: '添加游戏', exact: true })
    await dialog.getByRole('button', { name: new RegExp(filename.replace(/\./g, '\\.')) }).click()
    await expect(dialog.getByLabel('启动入口', { exact: true })).toHaveValue('data.xp3')
    const name = `我的游戏 ${width}`
    await dialog.getByLabel('游戏名称', { exact: true }).fill(name)
    await dialog.getByLabel('上传游戏封面', { exact: true }).setInputFiles({ name: 'cover.png', mimeType: 'image/png', buffer: cover })
    await expect(dialog.getByRole('button', { name: '保存游戏', exact: true })).toBeEnabled()
    await dialog.getByRole('button', { name: '保存游戏', exact: true }).click()
    await expect(dialog).toBeHidden()
    const card = page.locator('.game-card').filter({ hasText: name })
    await expect(card).toBeVisible()
    await expect(card.locator('.game-cover')).toBeVisible()
    const content = (await card.locator('.file-card-content').boundingBox())!
    expect(Math.abs(content.width - content.height)).toBeLessThan(1)
    const caption = (await card.locator('.card-info').boundingBox())!
    expect(caption.y + caption.height).toBeLessThanOrEqual(content.y + content.height + 1)
    const gameUrl = await card.getByRole('link').getAttribute('href')
    expect(gameUrl).toMatch(/^\/p\/[0-9a-zA-Z]{1,11}$/)
    const gameId = gameUrl!.split('/')[2]
    await page.reload()
    await expect(card).toBeVisible()
    await card.getByLabel('管理游戏', { exact: true }).click()
    await card.getByRole('button', { name: '编辑游戏', exact: true }).click()
    const editor = page.getByRole('dialog', { name: '编辑游戏', exact: true })
    await editor.getByLabel('游戏名称', { exact: true }).fill(`${name} 已编辑`)
    await editor.getByRole('button', { name: '保存游戏', exact: true }).click()
    await expect(editor).toBeHidden()
    await expect(card).toContainText('已编辑')
    await expect(card.getByRole('link')).toHaveAttribute('href', gameUrl!)
    await page.getByRole('button', { name: '打开搜索', exact: true }).click()
    const search = page.getByRole('searchbox', { name: '搜索游戏', exact: true })
    await search.fill('不存在的游戏')
    await search.press('Enter')
    await expect(page.locator('.game-card')).toHaveCount(0)
    await expect(page.getByText('没有找到相关游戏', { exact: true })).toBeVisible()
    await search.fill('')
    await search.press('Enter')
    await expect(card).toBeVisible()
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy()
    await page.screenshot({ path: `test-results/game-library-${width}.png`, fullPage: true })
    expect(errors).toEqual([])
    // This fixture verifies the real launch contract; its XP3 is synthetic.
    const libraryUrl = page.url()
    const [player] = await Promise.all([
      page.context().waitForEvent('page'),
      card.getByRole('link').click(),
    ])
    await expect(player).toHaveURL(new RegExp(`/p/${gameId}$`))
    await expect(page).toHaveURL(libraryUrl)
    await expect(card).toBeVisible()
    await expect.poll(() => player.evaluate(() => (window as any).REVARO_GAME?.entry)).toBe('data.xp3')
    const saveSpace = await player.evaluate(() => (window as any).REVARO_GAME.save_space)
    await player.reload()
    await expect.poll(() => player.evaluate(() => (window as any).REVARO_GAME?.save_space)).toBe(saveSpace)
    expect(await player.evaluate(() => crossOriginIsolated)).toBeTruthy()
    expect(await player.evaluate(() => window.opener === null)).toBeTruthy()
    await player.close()
    await card.getByLabel('管理游戏', { exact: true }).click()
    await card.getByRole('button', { name: '移除游戏', exact: true }).click()
    await page.getByRole('dialog', { name: '移除游戏', exact: true }).getByRole('button', { name: '移除条目', exact: true }).click()
    await expect(card).toHaveCount(0)
    expect((await page.request.get(`/api/files/${file.id}`)).status()).toBe(200)
    expect((await page.request.get(`/p/${gameId}/manifest`)).status()).toBe(404)
  })
}

test('directory games use original resource URLs and never create a public share', async ({ page }) => {
  await login(page)
  const headers = { origin: new URL(page.url()).origin }
  const folderName = `目录游戏-${Date.now()}`
  const created = await page.request.post('/api/directories', { headers, data: { parent_id: root, name: folderName } })
  expect(created.status()).toBe(201)
  const folder = await created.json()
  const data = Buffer.from('directory-xp3-resource')
  const resource = await uploadFixture(page, folder.id, 'data.xp3', 'application/octet-stream', data)
  await uploadFixture(page, folder.id, 'cover.png', 'image/png', cover)
  await library(page)
  await page.getByRole('button', { name: '添加游戏', exact: true }).first().click()
  const editor = page.getByRole('dialog', { name: '添加游戏', exact: true })
  await editor.getByRole('button', { name: new RegExp(folderName) }).click()
  await editor.getByRole('button', { name: '关联当前游戏目录', exact: true }).click()
  await expect(editor.getByLabel('启动入口', { exact: true })).toHaveValue('data.xp3')
  await editor.getByRole('button', { name: '保存游戏', exact: true }).click()
  await expect(editor).toBeHidden()
  const card = page.locator('.game-card').filter({ hasText: folderName })
  await expect(card.locator('.game-cover')).toBeVisible()
  const url = await card.getByRole('link').getAttribute('href')
  const manifest = await (await page.request.get(`${url}/manifest`)).json()
  expect(manifest.directory).toBe(true)
  const entry = manifest.entries.find((e: any) => e.path === 'data.xp3')
  expect(entry.url).toContain(`/resources/${resource.id}`)
  const response = await page.request.get(entry.url, { headers: { Range: 'bytes=0-8' } })
  expect(response.status()).toBe(206)
  expect(await response.body()).toEqual(data.subarray(0, 9))
  const shares = await (await page.request.get('/api/shares')).json()
  expect(JSON.stringify(shares)).not.toContain(folder.id)
  await page.reload()
  await expect(card).toBeVisible()
})

test('Siglus directory launch reads original files through the existing VFS', async ({ page }) => {
  await login(page)
  const headers = { origin: new URL(page.url()).origin }
  const folder = await (await page.request.post('/api/directories', { headers, data: { parent_id: root, name: `siglus-directory-${Date.now()}` } })).json()
  const bytes = Buffer.from('original-scene-resource')
  await uploadFixture(page, folder.id, 'Scene.pck', 'application/octet-stream', bytes)
  const created = await page.request.post('/api/library/games', { headers, data: { file_id: folder.id, name: 'Siglus 目录适配检查', engine: 'siglus', entry: 'Scene.pck' } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const game = await created.json()
  expect(typeof game.short_id).toBe('string')
  const manifest = await (await page.request.get(`/p/${game.short_id}/manifest`)).json()
  // Seed a save in the pre-migration namespace, then read it through the new URL.
  await page.evaluate(async space => {
    const db = await new Promise<IDBDatabase>((resolve, reject) => {
      const request = indexedDB.open(`${space}-v2-original`, 1)
      request.onupgradeneeded = () => request.result.createObjectStore('files')
      request.onsuccess = () => resolve(request.result)
      request.onerror = () => reject(request.error)
    })
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction('files', 'readwrite')
      tx.objectStore('files').put(new TextEncoder().encode('existing-save'), 'savedata/slot01.sav')
      tx.oncomplete = () => resolve()
      tx.onerror = () => reject(tx.error)
    })
    db.close()
  }, manifest.save_space)
  await page.route('**/galgame/siglus/renderer.js', route => route.fulfill({ contentType: 'text/javascript', body: `export async function selectRenderer() { return { backend: 'gl', maxTextureDimension2D: 8192 } }` }))
  // The real VM needs copyrighted scene data. Replace only its entry point;
  // the shipped player, worker, authenticated index and resource reads are real.
  await page.route('**/galgame/siglus/pkg/game_launcher.js', route => route.fulfill({ contentType: 'text/javascript', body: `
    export default async function init() {}
    export function start_siglus_from_directory() {
      window.__directoryScene = new TextDecoder().decode(globalThis.siglusReadFile('Scene.pck'));
      window.__loadedSave = new TextDecoder().decode(globalThis.siglusReadFile('savedata/slot01.sav'));
    }
  ` }))
  await page.goto(`/p/${game.short_id}`)
  await expect.poll(() => page.evaluate(() => (window as any).__directoryScene)).toBe(bytes.toString())
  await expect.poll(() => page.evaluate(() => (window as any).__loadedSave)).toBe('existing-save')
  await page.evaluate(() => (globalThis as any).gameFsWrite('savedata/slot01.sav', new TextEncoder().encode('updated-save')))
  await expect.poll(() => page.evaluate(() => (window as any).siglusProbe.saveWrites.length)).toBeGreaterThan(0)
  const renamed = await page.request.put(`/api/library/games/${game.id}`, { headers, data: {
    file_id: folder.id, name: 'Renamed Siglus game', engine: 'siglus', entry: 'Scene.pck',
  } })
  expect((await renamed.json()).short_id).toBe(game.short_id)
  await page.reload()
  await expect.poll(() => page.evaluate(() => (window as any).__loadedSave)).toBe('updated-save')
  const direct = await page.context().newPage()
  // Routes above belong to the first page; its reload exercises the actual VFS.
  const directResponse = await direct.goto(`/p/${game.short_id}`)
  expect(directResponse?.status()).toBe(200)
  expect(directResponse?.headers()['cross-origin-opener-policy']).toBe('same-origin')
  await direct.close()
  for (const suffix of ['', '/', '/index', '/manifest', '/archive']) {
    const old = await page.request.get(`/play/${game.id}${suffix}`, { maxRedirects: 0 })
    expect(old.status()).toBe(404)
    expect(old.headers().location).toBeUndefined()
  }
  await expect(page.locator('#error')).toBeHidden()
  expect(await page.evaluate(() => crossOriginIsolated)).toBeTruthy()
  await page.request.delete(`/api/library/games/${game.id}`, { headers })
})
