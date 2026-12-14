// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/favorite-counter-browser.tsx')

type Pill = {
  box: { x: number; y: number; width: number; height: number }
  padding: string
  gap: string
  background: string
  color: string
  heart: { width: number; color: string }
  count: { x: number; width: number; fontSize: string; fontWeight: string }
}

const pill = (row: string) =>
  browser.evaluate<Pill>(`(async()=>{
    for (let n = 0; n < 100 && !document.querySelector('#${row} button'); n++) await new Promise((r) => setTimeout(r, 20))
    await document.fonts.ready
    const root = document.querySelector('#${row} > span')
    const r = root.getBoundingClientRect()
    const cs = getComputedStyle(root)
    const heart = root.querySelector('button svg').getBoundingClientRect()
    const count = root.lastElementChild
    const c = count.getBoundingClientRect()
    return {
      box: { x: r.x, y: r.y, width: Math.round(r.width), height: r.height },
      padding: cs.paddingLeft + ' ' + cs.paddingRight,
      gap: cs.columnGap,
      background: cs.backgroundColor,
      color: cs.color,
      heart: { width: heart.width, color: getComputedStyle(root.querySelector('button')).color },
      count: { x: c.x - r.x, width: c.width, fontSize: getComputedStyle(count).fontSize, fontWeight: getComputedStyle(count).fontWeight }
    }
  })()`)

const state = (row: string) =>
  browser.evaluate<[string | null, string | null]>(
    `[document.getElementById('${row}').dataset.selected, document.getElementById('${row}').dataset.opened]`
  )

const press = async (x: number, y: number) => {
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1
    })
  await browser.evaluate('new Promise((r) => requestAnimationFrame(() => r(0)))')
}

const hover = async (x: number, y: number) => {
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
  await browser.evaluate('new Promise((r) => setTimeout(r, 250))')
}

beforeEach(async () => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.navigate(browser.origin)
})

describe('when the dark FavoriteCounter renders', () => {
  it('should draw md as Figma: 70 by 40, 12px sides, an 8px gap, a 20px Snow heart and a 16px semibold count on 10% white', async () => {
    const md = await pill('dark-md')
    // The count's width is the browser's text metrics: Figma's 70 within a pixel.
    expect(Math.abs(md.box.width - 70)).toBeLessThanOrEqual(1)
    expect([md.box.height, md.padding, md.gap, md.background, md.color]).toEqual([
      40,
      '12px 12px',
      '8px',
      'rgba(255, 255, 255, 0.1)',
      'rgb(252, 252, 252)'
    ])
    expect([
      md.heart.width,
      md.heart.color,
      md.count.x,
      md.count.fontSize,
      md.count.fontWeight
    ]).toEqual([20, 'rgb(252, 252, 252)', 40, '16px', '600'])
  })

  it('should draw sm as Figma: 46 by 24, 6px sides, a 4px gap, a 16px heart and a 12px count', async () => {
    const sm = await pill('dark-sm')
    expect(Math.abs(sm.box.width - 46)).toBeLessThanOrEqual(1)
    expect([
      sm.box.height,
      sm.padding,
      sm.gap,
      sm.heart.width,
      sm.count.x,
      sm.count.fontSize
    ]).toEqual([24, '6px 6px', '4px', 16, 26, '12px'])
  })

  it('should turn the pill 20% white under the pointer', async () => {
    const md = await pill('dark-md')
    await hover(md.box.x + 4, md.box.y + 20)
    expect((await pill('dark-md')).background).toBe('rgba(255, 255, 255, 0.2)')
  })
})

describe('when the light FavoriteCounter renders', () => {
  it('should draw a white pill with a black heart and count, Pearl under the pointer', async () => {
    const md = await pill('light-md')
    expect(Math.abs(md.box.width - 70)).toBeLessThanOrEqual(1)
    expect([md.box.height, md.background, md.color, md.heart.color]).toEqual([
      40,
      'rgb(255, 255, 255)',
      'rgb(0, 0, 0)',
      'rgb(0, 0, 0)'
    ])
    await hover(md.box.x + 4, md.box.y + 20)
    expect((await pill('light-md')).background).toBe('rgb(236, 235, 237)')
    const sm = await pill('light-sm')
    expect(sm.box.height).toBe(24)
  })
})

describe('when the pill is pressed', () => {
  it('should toggle the heart from its padding and from a plain count', async () => {
    const md = await pill('dark-md')
    await press(md.box.x + 3, md.box.y + 20)
    expect((await state('dark-md'))[0]).toBe('true')
    await press(md.box.x + md.count.x + 4, md.box.y + 20)
    expect((await state('dark-md'))[0]).toBe('false')
  })

  it('should run a count action from the count and the pill end, and toggle from the heart side', async () => {
    const md = await pill('dark-md-action')
    await press(md.box.x + md.count.x + 4, md.box.y + 20)
    await press(md.box.x + md.box.width - 3, md.box.y + 20)
    expect(await state('dark-md-action')).toEqual(['false', '2'])
    await press(md.box.x + 3, md.box.y + 20)
    expect(await state('dark-md-action')).toEqual(['true', '2'])
  })
})

describe('when the heart takes the keyboard focus', () => {
  it('should ring the whole pill', async () => {
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyDown',
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
    await browser.session.send('Input.dispatchKeyEvent', {
      type: 'keyUp',
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
    const ring = await browser.evaluate<string[]>(`(() => {
      const root = document.querySelector('#dark-md > span')
      const cs = getComputedStyle(root)
      return [document.activeElement === root.querySelector('button') ? 'heart' : 'other', cs.outlineStyle, cs.outlineWidth, getComputedStyle(root.querySelector('button')).outlineStyle]
    })()`)
    expect(ring).toEqual(['heart', 'solid', '2px', 'none'])
  })
})
