import { appendFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'

const browser = productionBrowser('apps/hud/test/browser/shop-dots.tsx')

async function open(mode: string, width: number, height: number) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false
  })
  const start = browser.session.runtimeErrors.length
  await browser.session.navigate(`${browser.origin}?mode=${mode}`)
  await waitForFixture(
    'Shop dots fixture',
    () => browser.evaluate<boolean>("Boolean(document.querySelector('main button'))"),
    Boolean,
    () => browser.evaluate('new Promise(resolve => requestAnimationFrame(resolve))'),
    () => browser.session.runtimeErrors.slice(start)
  )
}

type Geometry = {
  scale: number
  reserved: number
  bottom: number | null
  dot: number | null
  pill: number | null
  gap: number | null
  target: number[] | null
  pages: number
  current: string | null
  label: string | null
  card: number[]
  viewport: number
  arrow: number[] | null
}

function measure(selector: string) {
  return browser.evaluate<Geometry>(`(() => {
    const rail = document.querySelector(${JSON.stringify(selector)})
    const viewport = rail.firstElementChild
    const card = viewport.firstElementChild.firstElementChild
    const dotRow = rail.querySelector(':scope > :has(> button[aria-current])')
    const active = dotRow?.querySelector('[aria-current="true"]')
    const dot = dotRow?.querySelector('button:not([aria-current])')
    const arrow = rail.querySelector('button[aria-label="Next"]')
    const scale = Number(getComputedStyle(document.documentElement).getPropertyValue('--ui-scale'))
    const rect = element => element.getBoundingClientRect()
    const css = value => Math.round(value / scale * 10) / 10
    const target = dot && getComputedStyle(dot, '::after')
    const inset = name => parseFloat(target?.[name]) || 0
    return {
      scale, reserved: css(rect(rail).bottom - rect(card).bottom),
      bottom: dotRow ? css(rect(rail).bottom - rect(dotRow).bottom) : null,
      dot: dot ? css(rect(dot).width) : null, pill: active ? css(rect(active).width) : null,
      gap: dotRow ? parseFloat(getComputedStyle(dotRow).gap) : null,
      target: dot ? [css(rect(dot).width) - inset('left') - inset('right'), css(rect(dot).height) - inset('top') - inset('bottom')] : null,
      pages: dotRow?.children.length ?? 0, current: active?.getAttribute('aria-label') ?? null,
      label: dotRow?.getAttribute('aria-label') ?? null,
      card: [css(rect(card).width), css(rect(card).height)],
      viewport: css(rect(viewport).width),
      arrow: arrow ? [css(rect(arrow).width), css(rect(arrow).height), css(rect(arrow).top - rect(rail).top)] : null
    }
  })()`)
}

function record(mode: string, geometry: Geometry) {
  const path = process.env.SHOP_DOTS_MEASURE
  if (path) appendFileSync(path, JSON.stringify({ mode, ...geometry }) + '\n')
}

type Pager = {
  /** From the cards' foot to the rail's. */
  reserved: number
  /** From the cards' foot to the pill's top. */
  under: number | null
  bottom: number | null
  dot: number | null
  pill: number | null
  gap: number | null
  target: number[] | null
  pages: number
  current: string | null
  label: string | null
  height: number | null
  fill: string | null
  arrows: { size: number[]; visibility: string; opacity: string; pointerEvents: string }[]
}

/** A Shop Home carousel's pagination-carrousel: its page dots in the controls' pill under the cards, and the pill's arrows. */
function measurePager(selector: string) {
  return browser.evaluate<Pager>(`(() => {
    const rail = document.querySelector(${JSON.stringify(selector)})
    const card = rail.firstElementChild.firstElementChild.firstElementChild.firstElementChild
    const dotRow = rail.querySelector('[data-appearance="lobby"]')
    const pill = dotRow?.parentElement.parentElement
    const active = dotRow?.querySelector('[aria-current="true"]')
    const dot = dotRow?.querySelector('button:not([aria-current="true"])')
    const scale = Number(getComputedStyle(document.documentElement).getPropertyValue('--ui-scale'))
    const rect = element => element.getBoundingClientRect()
    const css = value => Math.round(value / scale * 10) / 10
    const target = dot && getComputedStyle(dot, '::after')
    const inset = name => parseFloat(target?.[name]) || 0
    return {
      reserved: css(rect(rail).bottom - rect(card).bottom),
      under: pill ? css(rect(pill).top - rect(card).bottom) : null,
      bottom: dotRow ? css(rect(rail).bottom - rect(dotRow).bottom) : null,
      dot: dot ? css(rect(dot).width) : null, pill: active ? css(rect(active).width) : null,
      gap: dotRow ? parseFloat(getComputedStyle(dotRow).gap) : null,
      target: dot ? [css(rect(dot).width) - inset('left') - inset('right'), css(rect(dot).height) - inset('top') - inset('bottom')] : null,
      pages: dotRow?.querySelectorAll('button').length ?? 0, current: active?.getAttribute('aria-label') ?? null,
      label: dotRow?.getAttribute('aria-label') ?? null,
      height: pill ? css(rect(pill).height) : null,
      fill: pill ? getComputedStyle(pill).backgroundColor : null,
      arrows: pill ? [...pill.querySelectorAll(':scope > button')].map(arrow => {
        const style = getComputedStyle(arrow)
        return { size: [css(rect(arrow).width), css(rect(arrow).height)], visibility: style.visibility, opacity: style.opacity, pointerEvents: style.pointerEvents }
      }) : []
    }
  })()`)
}

function recordPager(mode: string, pager: Pager) {
  const path = process.env.SHOP_DOTS_MEASURE
  if (path) appendFileSync(path, JSON.stringify({ mode, ...pager }) + '\n')
}

/** Moves the pointer onto the middle of what `selector` finds, or off the page, and lets the controls' fade end. */
async function hover(selector: string | null) {
  const point = selector
    ? await browser.evaluate<{ x: number; y: number }>(`(() => {
        const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect()
        return { x: box.left + box.width / 2, y: box.top + box.height / 2 }
      })()`)
    : { x: 1, y: 1 }
  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x: point.x,
    y: point.y
  })
  await browser.evaluate('new Promise(resolve => setTimeout(resolve, 250))')
}

const OUTFITS = '#shop [aria-labelledby="shop-home-outfits"] > div'
// Hidden at rest but still in the Tab order (never visibility: hidden), and taking no press.
const AT_REST = { visibility: 'visible', opacity: '0', pointerEvents: 'none' }
const SHOWN = { size: [28, 28], visibility: 'visible', opacity: '1', pointerEvents: 'auto' }

/** Presses Tab, or Shift+Tab with `back`, and lets the controls' fade end. */
async function tab(back = false) {
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9,
      modifiers: back ? 8 : 0
    })
  await browser.evaluate('new Promise(resolve => setTimeout(resolve, 250))')
}

describe('when Shop Home draws its carousels in the scaled HUD', () => {
  it.each([
    ['wide', 1280, 720],
    ['narrow', 800, 600]
  ] as const)(
    "should draw the Outfits rail's page dots alone at rest, 24px under the cards, with a 24px target each, in the %s layout",
    async (mode, width, height) => {
      await open(mode, width, height)
      await hover(null)
      const pager = await measurePager(OUTFITS)
      recordPager(mode, pager)
      expect(pager).toMatchObject({
        reserved: 64,
        under: 24,
        bottom: 17,
        dot: 14,
        pill: 40,
        gap: 10,
        target: [24, 24],
        label: 'Outfits pages',
        current: 'Outfits page 1',
        height: 32,
        fill: 'rgba(0, 0, 0, 0)'
      })
      expect(pager.pages).toBeGreaterThan(1)
      expect(pager.arrows).toEqual([
        expect.objectContaining(AT_REST),
        expect.objectContaining(AT_REST)
      ])
      expect(
        await browser.evaluate<string[]>(`(() => {
        const dot = document.querySelector('[aria-label="Outfits page 2"]')
        const box = dot.getBoundingClientRect()
        const scale = Number(getComputedStyle(document.documentElement).getPropertyValue('--ui-scale'))
        const x = box.left + box.width / 2, y = box.top + box.height / 2
        return [[x - 9 * scale, y], [x + 9 * scale, y], [x, y - 9 * scale], [x, y + 9 * scale]]
          .map(([x, y]) => { const hit = document.elementFromPoint(x, y); return hit === dot ? 'dot' : hit?.outerHTML.slice(0, 100) ?? 'none' })
      })()`)
      ).toEqual(['dot', 'dot', 'dot', 'dot'])
    }
  )

  it("should turn the dots into the controls while the rail is hovered: the pill's fill and its two arrows beside them", async () => {
    await open('wide', 1280, 720)
    await hover(OUTFITS)
    const pager = await measurePager(OUTFITS)
    recordPager('hovered', pager)
    expect(pager).toMatchObject({
      fill: 'rgba(0, 0, 0, 0.6)',
      height: 32,
      current: 'Outfits page 1'
    })
    expect(pager.arrows).toEqual([SHOWN, SHOWN])
    await hover(null)
    expect((await measurePager(OUTFITS)).arrows).toEqual([
      expect.objectContaining(AT_REST),
      expect.objectContaining(AT_REST)
    ])
  })

  it.each([
    ['none', 'var(--dcl-neutrals-snow)'],
    ['active', 'Highlight']
  ] as const)(
    'should outline the dot Tab reaches, and show the controls while the rail holds the focus, when forced colours are %s',
    async (forced, colour) => {
      await open('wide', 1280, 720)
      await hover(null)
      await browser.session.send('Emulation.setEmulatedMedia', {
        features: [{ name: 'forced-colors', value: forced }]
      })
      try {
        await browser.evaluate(`document.querySelector('[aria-label="Outfits page 1"]').focus()`)
        for (const type of ['keyDown', 'keyUp'] as const)
          await browser.session.send('Input.dispatchKeyEvent', {
            type,
            key: 'Tab',
            code: 'Tab',
            windowsVirtualKeyCode: 9
          })
        await browser.evaluate('new Promise(resolve => setTimeout(resolve, 250))')
        const focus = await browser.evaluate<{
          name: string | null
          visible: boolean
          outline: string
          expected: string
        }>(`(() => {
          const dot = document.activeElement
          const probe = document.createElement('span')
          probe.style.forcedColorAdjust = 'none'
          probe.style.color = ${JSON.stringify(colour)}
          document.body.append(probe)
          const expected = getComputedStyle(probe).color
          probe.remove()
          const style = getComputedStyle(dot)
          return { name: dot.getAttribute('aria-label'), visible: dot.matches(':focus-visible'),
            outline: [style.outlineStyle, style.outlineWidth, style.outlineColor].join(' '), expected }
        })()`)
        expect(focus).toMatchObject({
          name: 'Outfits page 2',
          visible: true,
          outline: `solid 2px ${focus.expected}`
        })
        expect((await measurePager(OUTFITS)).arrows.map((arrow) => arrow.opacity)).toEqual([
          '1',
          '1'
        ])
      } finally {
        await browser.session.send('Emulation.setEmulatedMedia', { features: [] })
      }
    }
  )

  it('should reach the hidden Next from outside the rail with Shift+Tab, showing the controls, and Tab out past it', async () => {
    await open('wide', 1280, 720)
    await hover(null)
    // What Tab reaches right after the Outfits rail's Next: focused, the rail holds no focus and its controls rest.
    const after = await browser.evaluate<{ focused: boolean } | null>(`(() => {
      const next = document.querySelector(${JSON.stringify(OUTFITS)}).querySelector('button[aria-label="Next outfits"]')
      const all = [...document.querySelectorAll('a[href], button:not(:disabled), input, [tabindex]:not([tabindex="-1"])')]
      const following = all.slice(all.indexOf(next) + 1)[0]
      if (!next || !following) return null
      following.setAttribute('data-after-outfits', '')
      following.focus()
      return { focused: document.activeElement === following }
    })()`)
    // Shift+Tab below starts from there.
    expect(after).toEqual({ focused: true })
    expect((await measurePager(OUTFITS)).arrows).toEqual([
      expect.objectContaining(AT_REST),
      expect.objectContaining(AT_REST)
    ])
    await tab(true)
    // Next, with focus the keyboard can see: its focus ring drawn, the controls shown.
    expect(
      await browser.evaluate<{
        name: string | null
        visible: boolean
        outline: string
      } | null>(`(() => {
        const next = document.activeElement
        if (!next?.closest(${JSON.stringify(OUTFITS)})) return null
        const style = getComputedStyle(next)
        return { name: next.getAttribute('aria-label'), visible: next.matches(':focus-visible'),
          outline: [style.outlineStyle, style.outlineWidth].join(' ') }
      })()`)
    ).toEqual({ name: 'Next outfits', visible: true, outline: 'solid 2px' })
    expect((await measurePager(OUTFITS)).arrows.map((arrow) => arrow.opacity)).toEqual(['1', '1'])
    await tab()
    expect(
      await browser.evaluate<boolean>(
        `document.activeElement?.hasAttribute('data-after-outfits') === true`
      )
    ).toBe(true)
  })

  it('should page Trending and New with the same pagination-carrousel', async () => {
    await open('wide', 1280, 720)
    await hover(null)
    for (const name of ['Trending', 'New']) {
      const pager = await measurePager(`[aria-label="${name}"] > div:last-child`)
      recordPager(name, pager)
      expect(pager).toMatchObject({
        reserved: 64,
        under: 24,
        bottom: 17,
        dot: 14,
        pill: 40,
        gap: 10,
        label: `${name} pages`,
        current: `${name} page 1`
      })
      expect(pager.pages).toBe(2)
      expect(pager.arrows).toEqual([
        expect.objectContaining(AT_REST),
        expect.objectContaining(AT_REST)
      ])
    }
  })

  it('should draw no pagination, and reserve no room for one, when all the outfits fit', async () => {
    await open('single', 1280, 720)
    const pager = await measurePager(OUTFITS)
    recordPager('single', pager)
    expect(pager).toMatchObject({ reserved: 0, bottom: null, pages: 0, arrows: [] })
    expect(
      await browser.evaluate(
        `document.querySelectorAll('#shop [aria-labelledby="shop-home-outfits"] [data-appearance="lobby"]').length`
      )
    ).toBe(0)
  })
})

describe('when the gallery and HUD showcase draw the original rail variants', () => {
  it('should preserve the default dots and the arrows-only geometry', async () => {
    await open('gallery', 1280, 720)
    for (const id of ['default', 'showcase', 'no-dots']) {
      const geometry = await measure(`#${id} > div`)
      record(id, geometry)
      expect(geometry.arrow?.slice(0, 2)).toEqual([31, 40])
      expect(geometry).toMatchObject(
        id === 'no-dots'
          ? { reserved: 0, pages: 0 }
          : {
              reserved: 16,
              bottom: 0,
              dot: 8,
              pill: 24,
              gap: 4,
              target: [8, 8],
              pages: 3
            }
      )
    }
  })
})
