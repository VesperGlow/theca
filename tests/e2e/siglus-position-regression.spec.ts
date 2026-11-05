import { test, expect, type Page } from '@playwright/test'
import { writeFile } from 'node:fs/promises'

const gameUrl = process.env.SIGLUS_REAL_GAME_URL

type Sprite = {
  image: string, position: number[], size: number[], original_size: number[],
  texture_center: number[], image_center: number[], pivot: number[], scale: number[],
  logical_quad: number[][], rotation: number[], mask: string | null,
  mask_offset: number[], visible: boolean, tr: number, objects: any[][],
}

async function state(page: Page) {
  return page.evaluate(() => ({
    ui: JSON.parse((window as any).__siglusUi || '{}'),
    sprites: JSON.parse((window as any).__siglusSprites || '[]') as Sprite[],
  }))
}

function portraits(sprites: Sprite[], pattern = /bs\d_.*_base/) {
  return sprites.filter(s => s.visible && s.tr === 255 && pattern.test(s.image))
}

// Check the full crop -> anchor -> quad calculation, including negative
// texture centers. Intentional scripted close-ups may extend outside the stage.
function checkGeometry(sprite: Sprite) {
  expect(sprite.original_size[0]).toBeGreaterThanOrEqual(sprite.size[0])
  expect(sprite.original_size[1]).toBeGreaterThanOrEqual(sprite.size[1])
  expect(sprite.texture_center).toEqual(sprite.image_center)
  expect(sprite.rotation).toEqual([0, 0, 0])
  const left = sprite.position[0] - (sprite.texture_center[0] + sprite.pivot[0]) * sprite.scale[0]
  const top = sprite.position[1] - (sprite.texture_center[1] + sprite.pivot[1]) * sprite.scale[1]
  const right = left + sprite.size[0] * sprite.scale[0]
  const bottom = top + sprite.size[1] * sprite.scale[1]
  for (const [i, point] of [[left, top], [right, top], [right, bottom], [left, bottom]].entries()) {
    expect(sprite.logical_quad[i][0]).toBeCloseTo(point[0], 3)
    expect(sprite.logical_quad[i][1]).toBeCloseTo(point[1], 3)
  }
  expect(sprite.objects.length, 'diagnostics must resolve the logical object owning the sprite').toBeGreaterThan(0)
}

test.use({ launchOptions: {
  ...(process.env.PLAYWRIGHT_EXECUTABLE_PATH ? { executablePath: process.env.PLAYWRIGHT_EXECUTABLE_PATH } : {}),
  args: ['--enable-unsafe-swiftshader', '--use-angle=swiftshader'],
} })

for (const backend of ['software', 'gl'] as const) {
  test(`real prologue preserves standing portraits, movement, expressions and cutins (${backend})`, async ({ page }, testInfo) => {
    test.skip(!gameUrl, 'Set SIGLUS_REAL_GAME_URL to a local Chinese Kinkoi share')
    test.setTimeout(1_200_000)
    expect(['localhost', '127.0.0.1', '[::1]']).toContain(new URL(gameUrl!).hostname)
    await page.setViewportSize({ width: 960, height: 540 })
    await page.addInitScript(({ backend }) => {
      const w = window as any
      w.__siglusProbeUi = true
      w.__siglusProbeSprites = true
      w.AudioContext = undefined
      w.webkitAudioContext = undefined
      Object.defineProperty(navigator, 'gpu', { configurable: true, value: undefined })
      if (backend === 'software') {
        const getContext = HTMLCanvasElement.prototype.getContext
        HTMLCanvasElement.prototype.getContext = function (type: string, ...args: any[]): any {
          return ['webgl2', 'webgpu'].includes(type) ? null : (getContext as any).call(this, type, ...args)
        }
      }
    }, { backend })
    const errors: string[] = []
    page.on('pageerror', error => errors.push(error.message))
    await page.goto(gameUrl!, { waitUntil: 'domcontentloaded' })
    await page.waitForFunction(() => (window as any).__siglusUi, {}, { timeout: 90_000 })
    expect(await page.evaluate(() => (window as any).siglusProbe.renderer.backend)).toBe(backend)
    await page.locator('canvas').click()

    // Targets are real dialogue and script layouts, never injected VM state.
    const targets = [
      { name: 'sylvia-entrance', text: /咚/, entrance: true },
      { name: 'sylvia-standing', text: /鞋跟很高/ },
      { name: 'elle-kidnap', text: /有紧急情况/ },
      { name: 'move-start', text: /希尔维公主，你在午休时从学校跑出去/ },
      { name: 'move-end-with-cutins', text: /鉴于昨天/ },
      { name: 'expression-after-cutins', text: /哎嘿☆/ },
      { name: 'boral-good-omen', text: /很吉利啊/ },
    ]
    const captures = new Map<string, Awaited<ReturnType<typeof state>>>()
    for (let step = 0; step < 2600 && captures.size < targets.length; step++) {
      const current = await state(page)
      if (step % 150 === 0) console.log(backend, step, current.ui.status, [...captures.keys()])
      const matches = (t: typeof targets[number], snapshot: Awaited<ReturnType<typeof state>>) =>
        t.entrance ? snapshot.ui.waiting && portraits(snapshot.sprites, /bs3_sy_.*_base/).length > 0
          : t.text.test(snapshot.ui.text || '')
      const target = targets.find(t => !captures.has(t.name) && matches(t, current))
      if (target) {
        // Let motion/wipes finish while staying on the same dialogue.
        await page.setViewportSize({ width: 1280, height: 720 })
        await page.waitForTimeout(1600)
        const captured = await state(page)
        expect(matches(target, captured), 'remain at the same dialogue while the layout settles').toBe(true)
        captures.set(target.name, captured)
        await writeFile(testInfo.outputPath(`${target.name}-${backend}.json`), JSON.stringify(captured, null, 2))
        await page.screenshot({ path: testInfo.outputPath(`${target.name}-${backend}.png`) })
        for (const sprite of portraits(captured.sprites)) checkGeometry(sprite)
        await page.setViewportSize({ width: 960, height: 540 })
      }
      if (captures.size === targets.length) break
      // Holding through a rendered frame avoids losing key edges on slow GL.
      const redraws = (await state(page)).ui.redraws
      await page.keyboard.down('Space')
      await page.waitForFunction(n => JSON.parse((window as any).__siglusUi || '{}').redraws > n, redraws, { timeout: 30_000 })
      await page.keyboard.up('Space')
      await page.waitForTimeout(160)
    }
    expect([...captures.keys()]).toEqual(targets.map(t => t.name))
    const get = (name: string, pattern?: RegExp) => portraits(captures.get(name)!.sprites, pattern)
    expect(get('sylvia-entrance', /bs3_sy_.*_base/)[0].position).toEqual([960, -300])
    const standing = get('sylvia-standing', /bs1_sy_.*_base/)[0]
    expect(standing.position).toEqual([960, -150])
    expect(standing.original_size).toEqual([1280, 1380])

    const kidnap = captures.get('elle-kidnap')!
    const balloon = kidnap.sprites.filter(s => /cutin_frame_balloon_s\.g00/.test(s.image))
    expect(balloon).toHaveLength(2)
    for (const sprite of [...balloon, ...get('elle-kidnap', /bs1_sy_.*_base/)]) {
      expect(sprite.mask).toContain('cutin_frame_balloon_s_mask.g00')
      expect(sprite.mask_offset).toEqual([-660, 160])
    }
    expect(get('elle-kidnap', /bs3_er_.*_base/)[0].position).toEqual([960, -300])
    expect(get('elle-kidnap', /bs3_er_.*_base/)[0].mask).toBeNull()

    const start = get('move-start', /bs1_sy_.*_base/)[0]
    const moved = get('move-end-with-cutins', /bs1_sy_.*_base/)[0]
    const expression = get('expression-after-cutins', /bs1_sy_.*_base/)[0]
    expect(start.position).toEqual([590, -150])
    expect(moved.position).toEqual([490, -150])
    expect(expression.position).toEqual(moved.position)
    expect(expression.image).not.toBe(moved.image)
    expect(expression.texture_center).toEqual(moved.texture_center)
    expect(captures.get('move-end-with-cutins')!.sprites.some(s => s.mask?.includes('cutin_frame'))).toBe(true)
    expect(get('expression-after-cutins', /bs1_sy_.*_base/)[0].mask).toBeNull()

    const multi = get('boral-good-omen', /bs1_(bo|sy|er)_.*_base/)
    expect(multi).toHaveLength(3)
    for (const [character, x] of [['bo', 360], ['sy', 960], ['er', 1560]] as const) {
      const sprite = multi.find(s => s.image.includes(`bs1_${character}_`))!
      expect(sprite.position).toEqual([x, -150])
      expect(sprite.scale).toEqual([1, 1])
      expect(sprite.mask).toBeNull()
      // These three settled standing portraits have the specified script
      // slots; do not apply this visibility rule to intentional close-ups.
      expect(sprite.logical_quad[0][0]).toBeGreaterThanOrEqual(0)
      expect(sprite.logical_quad[1][0]).toBeLessThanOrEqual(1920)
    }

    await expect(page.getByRole('alert')).toBeHidden()
    expect(errors).toEqual([])
  })
}
