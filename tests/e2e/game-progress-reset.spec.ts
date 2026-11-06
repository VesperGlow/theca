import { test, expect, type Page } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { failApplicationRequest, login, uploadFixture } from './helpers'

const root = '00000000-0000-0000-0000-000000000000'
const paths = ['savedata/manual.sav', 'save/auto.sav', 'save/quick.sav', 'savedata/system.dat', '__revaro_conflicts/old.sav', 'key.toml', 'save/GlobalPreference.xml']
const databases = (space: string) => [`krkr2-space-${space}`, `${space}-v2-original`, `${space}-v2-chinese`]

async function seed(page: Page, names: string[], entries = paths) {
  await page.evaluate(async ({ names, paths }) => {
    for (const name of names) {
      const db = await new Promise<IDBDatabase>((resolve, reject) => {
        const request = indexedDB.open(name, 1)
        request.onupgradeneeded = () => request.result.createObjectStore('files')
        request.onerror = () => reject(request.error)
        request.onsuccess = () => resolve(request.result)
      })
      await new Promise<void>((resolve, reject) => {
        const tx = db.transaction('files', 'readwrite')
        for (const path of paths) tx.objectStore('files').put(new TextEncoder().encode(path), path)
        tx.oncomplete = () => resolve()
        tx.onerror = () => reject(tx.error)
      })
      db.close()
    }
  }, { names, paths: entries })
}

async function keys(page: Page, name: string) {
  return page.evaluate(name => new Promise<string[]>((resolve, reject) => {
    const request = indexedDB.open(name, 1)
    request.onerror = () => reject(request.error)
    request.onsuccess = () => {
      const db = request.result, tx = db.transaction('files'), query = tx.objectStore('files').getAllKeys()
      tx.oncomplete = () => { db.close(); resolve(query.result.map(String).sort()) }
      tx.onerror = () => { db.close(); reject(tx.error) }
    }
  }), name)
}

for (const engine of ['kirikiri2', 'siglus']) {
  test(`${engine}: confirmed reset isolates cloud, browser and running VM progress`, async ({ page }) => {
    await login(page)
    const headers = { origin: new URL(page.url()).origin }
    const name = `reset-${engine}-${Date.now()}`
    const folderResponse = await page.request.post('/api/directories', { headers, data: { parent_id: root, name } })
    expect(folderResponse.ok()).toBeTruthy()
    const folder = await folderResponse.json()
    const entry = engine === 'siglus' ? 'Scene.pck' : 'data.xp3'
    const resource = await uploadFixture(page, folder.id, entry, 'application/octet-stream', Buffer.from('original resource'))
    const cover = readFileSync(new URL('../../crates/revaro-web/static/apple-touch-icon.png', import.meta.url))
    const input = { file_id: folder.id, name, engine, entry, key_config: engine === 'siglus' ? 'keep key.toml' : null, cover: `data:image/png;base64,${cover.toString('base64')}` }
    const created = await page.request.post('/api/library/games', { headers, data: input })
    expect(created.ok(), await created.text()).toBeTruthy()
    const game = await created.json()
    const otherResponse = await page.request.post('/api/library/games', { headers, data: { ...input, name: `${name}-other` } })
    expect(otherResponse.ok()).toBeTruthy()
    const other = await otherResponse.json()
    const manifestUrl = `/p/${game.short_id}/manifest`
    const meta = await (await page.request.get(manifestUrl)).json()
    const otherMeta = await (await page.request.get(`/p/${other.short_id}/manifest`)).json()
    expect(meta.save_space).not.toBe(otherMeta.save_space)
    expect(meta.save_space).not.toBe(meta.legacy_save_space)
    const originalGame = (await (await page.request.get('/api/library/games')).json()).find((item: any) => item.id === game.id)
    for (const path of paths.slice(0, 4)) {
      expect((await page.request.put(`${meta.save_api}/${path}`, { headers, data: Buffer.from(path) })).ok()).toBeTruthy()
    }
    expect((await page.request.put(`${meta.save_api}/savedata/manual.sav`, { headers, data: Buffer.from('conflict') })).status()).toBe(409)
    await page.request.put(`${otherMeta.save_api}/save/slot.sav`, { headers, data: Buffer.from('other game') })
    await seed(page, [...databases(meta.save_space), ...databases(otherMeta.save_space)])
    await seed(page, databases(meta.legacy_save_space), [...paths, 'savedata/legacy-only.sav'])
    await page.evaluate(space => {
      localStorage.setItem('krkr2-spaces', JSON.stringify([space, 'unrelated-space']))
      localStorage.setItem('krkr2-last-space', space)
      localStorage.setItem('unrelated-progress', 'keep')
    }, meta.save_space)

    const navigation = page.getByRole('navigation', { name: '主导航', exact: true })
    await navigation.getByLabel('内容库', { exact: true }).click()
    await navigation.getByRole('link', { name: 'Galgame', exact: true }).click()
    const card = page.locator('.game-card').filter({ has: page.getByRole('link', { name: `启动 ${name}`, exact: true }) })
    await card.getByLabel('管理游戏', { exact: true }).click()
    const resetButton = card.getByRole('button', { name: '重置游戏进度', exact: true })
    await expect(resetButton).toHaveClass(/danger/)
    await resetButton.click()
    const dialog = page.getByRole('dialog', { name: '重置游戏进度', exact: true })
    await expect(dialog).toContainText('永久删除')
    await expect(dialog).toContainText('无法恢复')
    await dialog.getByRole('button', { name: '取消', exact: true }).click()
    expect((await (await page.request.get(meta.save_api)).json()).files).toHaveLength(4)
    expect(await keys(page, databases(meta.save_space)[0])).toContain('savedata/manual.sav')

    const player = await page.context().newPage()
    // Only the copyrighted VM entry point is replaced. Both shipped players,
    // IndexedDB bridges, sync adapter, manifests and reset API remain real.
    if (engine === 'siglus') {
      await player.route('**/galgame/siglus/renderer.js', route => route.fulfill({ contentType: 'text/javascript', body: "export async function selectRenderer() { return { backend: 'gl' } }" }))
      await player.route('**/galgame/siglus/pkg/game_launcher.js', route => route.fulfill({ contentType: 'text/javascript', body: `
        export default async function init() {}
        export function start_siglus_from_directory() {
          window.__vmBoot = crypto.randomUUID();
          window.__loadedSave = siglusFileExists('savedata/manual.sav');
        }
      ` }))
    } else {
      await player.route('**/galgame/kirikiri2/index.js', route => route.fulfill({ contentType: 'text/javascript', body: `
        window.__memory = new Map();
        window.FS = { mkdir() {}, writeFile(path, bytes) { __memory.set(path, bytes) } };
        Module.addRunDependency = () => {};
        Module.removeRunDependency = name => { if (name === 'user-file') {
          window.__vmBoot = crypto.randomUUID();
          window.__loadedSave = __memory.has('/savedata/manual.sav');
        } };
        Module.preRun.forEach(callback => callback());
      ` }))
    }
    await player.goto(`/p/${game.short_id}`)
    await expect.poll(() => player.evaluate(() => (window as any).__loadedSave)).toBe(true)
    expect((await (await page.request.get(meta.save_api)).json()).files.map((file: any) => file.path)).toContain('savedata/legacy-only.sav')
    const boot = await player.evaluate(() => (window as any).__vmBoot)
    await player.evaluate(() => {
      const cloud = (window as any).__revaroCloud
      cloud.queueWrite('save/pending.sav', new TextEncoder().encode('pending progress'))
      for (const timer of cloud.timers.values()) clearTimeout(timer)
    })
    await card.getByLabel('管理游戏', { exact: true }).click()
    await resetButton.click()
    if (engine === 'siglus') {
      const fault = await failApplicationRequest(page, meta.save_api, '存档服务暂时不可用')
      await dialog.getByRole('button', { name: '确认重置', exact: true }).click()
      await expect(dialog.getByRole('alert')).toHaveText('存档服务暂时不可用')
      await expect(dialog.getByRole('button', { name: '确认重置', exact: true })).toBeEnabled()
      expect((await (await page.request.get(meta.save_api)).json()).files.length).toBeGreaterThan(0)
      await fault.clear()
    }
    await dialog.getByRole('button', { name: '确认重置', exact: true }).click()
    await expect(dialog).toBeHidden()
    await player.waitForFunction(boot => (window as any).__vmBoot && (window as any).__vmBoot !== boot, boot)
    await expect.poll(() => player.evaluate(() => (window as any).__loadedSave)).toBe(false)
    expect(await player.evaluate(() => (window as any).__revaroCloud.generation)).toBe(1)
    for (const db of databases(meta.save_space)) {
      expect((await keys(page, db)).map(path => path.replace(/^\/+/, ''))).toEqual(['key.toml', 'save/GlobalPreference.xml'])
    }
    for (const db of databases(otherMeta.save_space)) expect(await keys(page, db)).toEqual([...paths].sort())
    for (const db of databases(meta.legacy_save_space)) expect(await keys(page, db)).toEqual([...paths, 'savedata/legacy-only.sav'].sort())
    expect(await page.evaluate(() => JSON.parse(localStorage.getItem('krkr2-spaces')!))).toEqual(['unrelated-space'])
    expect(await page.evaluate(() => localStorage.getItem('krkr2-last-space'))).toBeNull()
    expect(await page.evaluate(() => localStorage.getItem('unrelated-progress'))).toBe('keep')
    const cloud = await (await page.request.get(meta.save_api)).json()
    expect(cloud).toMatchObject({ generation: 1, files: [], conflicts: [] })
    const stale = await page.request.put(`${meta.save_api}/save/offline.sav`, { headers, data: Buffer.from('offline progress') })
    expect(stale.status()).toBe(409)
    expect((await stale.json()).error.code).toBe('save_reset')
    expect((await (await page.request.get(otherMeta.save_api)).json()).files).toHaveLength(1)
    expect((await (await page.request.get('/api/library/games')).json()).find((item: any) => item.id === game.id)).toEqual(originalGame)
    expect(await (await page.request.get(`/api/files/${resource.id}/download`)).body()).toEqual(Buffer.from('original resource'))
    await player.evaluate(async engine => {
      const w = window as any, data = new TextEncoder().encode('fresh progress')
      if (engine === 'siglus') w.gameFsWrite('save/fresh.sav', data)
      else w.VLFS.onWriteClose('/save/fresh.sav', data)
      await w.__revaroCloud.flush()
    }, engine)
    expect((await (await page.request.get(meta.save_api)).json()).files.map((file: any) => file.path)).toEqual(['save/fresh.sav'])
    // An independent device has no storage event. A stale queued write must
    // still cause a VM restart and clear this device's unsynchronized bytes.
    const secondBoot = await player.evaluate(() => (window as any).__vmBoot)
    await player.evaluate(engine => {
      const w = window as any, data = new TextEncoder().encode('offline progress')
      if (engine === 'siglus') w.gameFsWrite('save/offline-device.sav', data)
      else w.VLFS.onWriteClose('/save/offline-device.sav', data)
      for (const timer of w.__revaroCloud.timers.values()) clearTimeout(timer)
    }, engine)
    expect((await page.request.delete(meta.save_api, { headers })).ok()).toBeTruthy()
    await Promise.all([
      player.waitForEvent('framenavigated', { predicate: frame => frame === player.mainFrame() }),
      player.evaluate(() => (window as any).__revaroCloud.flush()),
    ])
    await player.waitForFunction(boot => (window as any).__vmBoot && (window as any).__vmBoot !== boot, secondBoot)
    await expect.poll(() => player.evaluate(() => (window as any).__revaroCloud?.generation)).toBe(2)
    expect((await (await page.request.get(meta.save_api)).json()).files).toHaveLength(0)
    await player.close()
    // A later launch must not migrate the retained share copy back into saves.
    await page.addScriptTag({ url: '/galgame/cloud-saves.js' })
    await page.evaluate(meta => (window as any).RevaroCloudSaves.prepare(meta), meta)
    expect((await keys(page, databases(meta.save_space)[0])).map(path => path.replace(/^\/+/, ''))).toEqual(['key.toml', 'save/GlobalPreference.xml'])
    // Reset does not require launching or reading the game's source resources.
    expect((await page.request.delete(`/api/files/${folder.id}`, { headers })).ok()).toBeTruthy()
    await page.reload()
    await expect(card).toContainText('源文件不可用')
    await card.getByLabel('管理游戏', { exact: true }).click()
    await resetButton.click()
    await dialog.getByRole('button', { name: '确认重置', exact: true }).click()
    await expect(dialog).toBeHidden()
    expect((await (await page.request.get(meta.save_api)).json()).generation).toBe(3)
  })
}
