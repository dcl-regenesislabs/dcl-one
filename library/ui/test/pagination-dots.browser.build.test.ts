// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/pagination-dots-browser.tsx')

type Dot = {
  x: number
  y: number
  width: number
  height: number
  background: string
  current: string | null
  target: { width: number; height: number; left: number; top: number }
}

const dots = (row: string) =>
  browser.evaluate<Dot[]>(`(async()=>{
    for (let n = 0; n < 100 && !document.querySelector('#${row} button'); n++) await new Promise((r) => setTimeout(r, 20))
    return Array.from(document.querySelectorAll('#${row} button')).map((b)=>{
      const r=b.getBoundingClientRect()
      const after=getComputedStyle(b,'::after')
      const width=parseFloat(after.width), height=parseFloat(after.height)
      return {x:r.x,y:r.y,width:r.width,height:r.height,background:getComputedStyle(b).backgroundColor,current:b.getAttribute('aria-current'),
        target:{width,height,left:r.x+parseFloat(after.left),top:r.y+parseFloat(after.top)}}
    })
  })()`)

const press = async (dot: Dot) => {
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x: dot.target.left + 1,
      y: dot.target.top + 1,
      button: 'left',
      clickCount: 1
    })
}

beforeEach(async () => {
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await browser.session.navigate(browser.origin)
})

describe('when the default dots render', () => {
  it('should draw 14px dots 8px apart and a 40px ruby pill for the current page', async () => {
    const row = await dots('default')
    expect(row.map((d) => [d.width, d.height])).toEqual([
      [14, 14],
      [40, 14],
      [14, 14],
      [14, 14]
    ])
    expect(row[1]!.x - (row[0]!.x + row[0]!.width)).toBe(8)
    expect(row.map((d) => d.background)).toEqual([
      'rgba(255, 255, 255, 0.2)',
      'rgb(255, 45, 85)',
      'rgba(255, 255, 255, 0.2)',
      'rgba(255, 255, 255, 0.2)'
    ])
  })
})

describe('when Weekly Rituals clips its slides', () => {
  it('should keep adjacent idle dot targets reachable at their edges', async () => {
    await browser.evaluate(`(async () => {
      for (let n = 0; n < 100 && !document.querySelector('#weekly-rituals [data-spacing]'); n++)
        await new Promise((resolve) => setTimeout(resolve, 20))
      document.querySelector('#weekly-rituals [data-spacing]').scrollIntoView({ block: 'center' })
    })()`)
    const hit = await browser.evaluate<{
      hits: number[][]
      widths: number[]
      x: number
      y: number
    }>(`(() => {
      const buttons = Array.from(document.querySelectorAll('#weekly-rituals [data-spacing] > button'))
      const centres = buttons.map((button) => {
        const r = button.getBoundingClientRect()
        return { x: r.x + r.width / 2, y: r.y + r.height / 2 }
      })
      const hits = centres.map(({ x, y }) =>
        [-10, 10].flatMap((dx) => [-11, 11].map((dy) =>
          buttons.indexOf(document.elementFromPoint(x + dx, y + dy)))))
      const widths = buttons.map((button) => parseFloat(getComputedStyle(button, '::after').width))
      return { hits, widths, x: centres[1].x + 10, y: centres[1].y + 11 }
    })()`)
    expect(hit.widths).toEqual([50, 24, 24])
    expect(hit.hits).toEqual([
      [0, 0, 0, 0],
      [1, 1, 1, 1],
      [2, 2, 2, 2]
    ])
    for (const type of ['mousePressed', 'mouseReleased'] as const)
      await browser.session.send('Input.dispatchMouseEvent', {
        type,
        x: hit.x,
        y: hit.y,
        button: 'left',
        clickCount: 1
      })
    expect(
      await browser.evaluate(
        `document.querySelector('#weekly-rituals [aria-current="true"]').ariaLabel`
      )
    ).toBe('Go to slide 2')
  })
})

describe('when the yellow tone renders', () => {
  it('should fill only the current page with the brand yellow', async () => {
    const row = await dots('yellow')
    expect(row.map((d) => d.background)).toEqual([
      'rgba(255, 255, 255, 0.2)',
      'rgb(255, 201, 91)',
      'rgba(255, 255, 255, 0.2)',
      'rgba(255, 255, 255, 0.2)'
    ])
  })
})

describe('when the Lobby dots render', () => {
  it('should use the existing Lobby hover fill and select the pressed page', async () => {
    const row = await dots('lobby')
    expect(row.map((dot) => dot.width)).toEqual([14, 40, 14, 14])
    const last = row[3]!
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x: last.x + last.width / 2,
      y: last.y + last.height / 2
    })
    expect((await dots('lobby'))[3]!.background).toBe('rgba(255, 255, 255, 0.6)')
    await press(last)
    expect((await dots('lobby')).map((dot) => dot.current)).toEqual([null, null, null, 'true'])
  })

  it('should give adjacent inactive dots 24px square pointer targets that do not overlap', async () => {
    await dots('lobby')
    // The dot the pointer hits 11px left, right, above and below the centres of the two inactive dots at the end. Chrome
    // hit-tests whole pixels, so 11px right of a centre is inside a 24px wide target and outside a 22px one.
    const hits = await browser.evaluate<number[][]>(`(()=>{
      const buttons = Array.from(document.querySelectorAll('#lobby button'))
      return [2, 3].map((i) => {
        const r = buttons[i].getBoundingClientRect()
        const x = r.x + r.width / 2, y = r.y + r.height / 2
        return [[-11, 0], [11, 0], [0, -11], [0, 11]].map(([dx, dy]) =>
          buttons.indexOf(document.elementFromPoint(x + dx, y + dy)))
      })
    })()`)
    expect(hits).toEqual([
      [2, 2, 2, 2],
      [3, 3, 3, 3]
    ])
    const [left, right] = (await dots('lobby')).slice(2)
    expect(right!.x - left!.x).toBe(24)
    for (const dot of [left!, right!])
      expect([dot.target.width, dot.target.height]).toEqual([24, 24])
    expect(right!.target.left).toBe(left!.target.left + left!.target.width)
  })
})

describe('when the plain dots render', () => {
  it('should draw 8px dots on a 16px pitch, the current one white', async () => {
    const row = await dots('plain')
    expect(row.map((d) => [d.width, d.height])).toEqual(Array(4).fill([8, 8]))
    expect(row.slice(1).map((d, i) => d.x - row[i]!.x)).toEqual([16, 16, 16])
    expect(row.map((d) => d.background)).toEqual([
      'rgba(255, 255, 255, 0.4)',
      'rgb(255, 255, 255)',
      'rgba(255, 255, 255, 0.4)',
      'rgba(255, 255, 255, 0.4)'
    ])
  })

  it('should give each dot a 24px high target that meets its neighbours without overlapping them', async () => {
    const row = await dots('plain')
    for (const dot of row) expect([dot.target.width, dot.target.height]).toEqual([16, 24])
    for (let i = 1; i < row.length; i++)
      expect(row[i]!.target.left).toBe(row[i - 1]!.target.left + row[i - 1]!.target.width)
  })

  it('should move the current page to a dot pressed at the edge of its target', async () => {
    const row = await dots('plain')
    await press(row[3]!)
    expect((await dots('plain')).map((d) => d.current)).toEqual([null, null, null, 'true'])
  })
})

describe('when the plain dots use the wide spacing', () => {
  it('should draw them on a 32px pitch with 32x24 targets that do not overlap', async () => {
    const row = await dots('wide')
    expect(row.map((d) => [d.width, d.height])).toEqual(Array(4).fill([8, 8]))
    expect(row.slice(1).map((d, i) => d.x - row[i]!.x)).toEqual([32, 32, 32])
    for (const dot of row) expect([dot.target.width, dot.target.height]).toEqual([32, 24])
    for (let i = 1; i < row.length; i++)
      expect(row[i]!.target.left).toBe(row[i - 1]!.target.left + row[i - 1]!.target.width)
  })
})

describe('when colours are forced', () => {
  it('should keep a hovered default dot as a system button and outline the focus in the highlight', async () => {
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [
        { name: 'forced-colors', value: 'active' },
        { name: 'prefers-reduced-motion', value: 'reduce' }
      ]
    })
    const row = await dots('default')
    const at = row[0]!
    await browser.session.send('Input.dispatchMouseEvent', {
      type: 'mouseMoved',
      x: at.x + at.width / 2,
      y: at.y + at.height / 2
    })
    await browser.evaluate(`document.querySelectorAll('#default button')[1].focus()`)
    for (const type of ['keyDown', 'keyUp'] as const)
      await browser.session.send('Input.dispatchKeyEvent', { type, key: 'Tab', code: 'Tab' })
    const colours = await browser.evaluate<{
      hovered: string
      resting: string
      outline: string
      highlight: string
      focused: number
    }>(`(()=>{
      const buttons = Array.from(document.querySelectorAll('#default button'))
      const probe = document.createElement('span')
      probe.style.forcedColorAdjust = 'none'
      document.body.append(probe)
      probe.style.color = 'Highlight'
      const highlight = getComputedStyle(probe).color
      probe.remove()
      return { hovered: getComputedStyle(buttons[0]).backgroundColor, resting: getComputedStyle(buttons[3]).backgroundColor,
        outline: getComputedStyle(buttons[2]).outlineColor, highlight, focused: buttons.indexOf(document.activeElement) }
    })()`)
    expect(colours.focused).toBe(2)
    expect(colours.hovered).toBe(colours.resting)
    expect(colours.outline).toBe(colours.highlight)
  })
})
