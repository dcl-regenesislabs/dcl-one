// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/saved-outfits.tsx')
const evaluate = browser.evaluate
const TIMEOUT = 60_000
// The HUD scales its 1080-reference canvas to the window height: 1080, 620 (a small window) and 480.
const SCALES = [1, 620 / 1080, 480 / 1080]

type Box = { top: number; bottom: number; left: number; right: number }
type Reveal = { frame: Box; equip: Box; equipOpacity: string; equipHit: boolean }

async function ready({
  scale = 1,
  rows = 'two'
}: { scale?: number; rows?: 'two' | 'single' } = {}) {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: Math.round(1920 * scale),
    height: Math.round(1080 * scale),
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.navigate(`${browser.origin}?scale=${scale}&rows=${rows}`)
  await evaluate(
    "(async()=>{for(let n=0;n<100&&!document.querySelector(\"[aria-label='Outfit 1'],[aria-label='Save outfit in slot 1']\");n++)await new Promise(r=>setTimeout(r,20))})()"
  )
  await mouseTo(1, 1)
}

// The hover and focus reveals run for --dur-tap; wait past it.
const settle = () =>
  evaluate(
    'new Promise(r=>setTimeout(()=>requestAnimationFrame(()=>requestAnimationFrame(r)),250))'
  )

async function mouseTo(x: number, y: number) {
  await browser.session.send('Input.dispatchMouseEvent', {
    type: 'mouseMoved',
    x,
    y,
    pointerType: 'mouse'
  })
}

async function click(x: number, y: number) {
  await mouseTo(x, y)
  await settle()
  for (const type of ['mousePressed', 'mouseReleased'])
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1,
      pointerType: 'mouse'
    })
}

async function tab() {
  for (const type of ['keyDown', 'keyUp'])
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: 'Tab',
      code: 'Tab',
      windowsVirtualKeyCode: 9
    })
}

const card = (n: number) => `document.querySelector('[aria-label="Outfit ${n}"]').parentElement`
const box = (element: string) =>
  `(()=>{const r=(${element}).getBoundingClientRect();return{top:r.top,bottom:r.bottom,left:r.left,right:r.right}})()`

async function centerOf(element: string) {
  const r = await evaluate<Box>(box(element))
  return { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }
}

async function hover(n: number) {
  const { x, y } = await centerOf(`document.querySelector('[aria-label="Outfit ${n}"]')`)
  await mouseTo(x, y)
  await settle()
}

// The saved outfit n's hover frame and EQUIP button, and whether EQUIP takes the pointer at its center.
const reveal = (n: number) =>
  evaluate<Reveal>(`(()=>{const c=${card(n)},f=c.firstElementChild,e=c.querySelector('[aria-label="EQUIP"]'),b=x=>{const r=x.getBoundingClientRect();return{top:r.top,bottom:r.bottom,left:r.left,right:r.right}},r=e.getBoundingClientRect(),h=document.elementFromPoint((r.left+r.right)/2,(r.top+r.bottom)/2);
    return{frame:b(f),equip:b(e),equipOpacity:getComputedStyle(e).opacity,equipHit:h===e||e.contains(h)}})()`)

// Whether every sampled point inside the element finds that element on top: its center and four points a
// quarter in from its edges, inside its rounded corners.
const reachable = (element: string) =>
  evaluate<boolean[]>(`(()=>{const e=${element},r=e.getBoundingClientRect();
    return [[.5,.5],[.25,.25],[.75,.25],[.25,.75],[.75,.75]].map(([x,y])=>{const h=document.elementFromPoint(r.left+r.width*x,r.top+r.height*y);return h===e||e.contains(h)})})()`)

const deleteButton = (n: number) => `document.querySelector('[aria-label="Delete Outfit ${n}"]')`
const events = () => evaluate<string[]>('window.outfitEvents')

describe('when a saved outfit in the first row is hovered', () => {
  for (const scale of SCALES)
    it(
      `should leave the delete button of the outfit below visible and reachable at scale ${scale.toFixed(3)}`,
      async () => {
        await ready({ scale })
        for (let column = 1; column <= 5; column++) {
          const below = column + 5
          await hover(column)
          const shown = await reveal(column)
          expect(shown.equipOpacity, `EQUIP of outfit ${column}`).toBe('1')
          expect(shown.equipHit, `EQUIP of outfit ${column}`).toBe(true)
          const next = await evaluate<Box>(box(card(below)))
          expect(
            Math.max(shown.frame.bottom, shown.equip.bottom),
            `outfit ${column} over outfit ${below}`
          ).toBeLessThanOrEqual(next.top)
          expect(await reachable(deleteButton(below)), `Delete Outfit ${below}`).toEqual([
            true,
            true,
            true,
            true,
            true
          ])
        }
      },
      TIMEOUT
    )

  it(
    'should delete the outfit below when the pointer moves from the hovered outfit to its delete button',
    async () => {
      await ready()
      await hover(1)
      const target = await centerOf(deleteButton(6))
      await click(target.x, target.y)
      expect(await events()).toEqual(['delete 6'])
    },
    TIMEOUT
  )
})

describe('when a saved outfit in the last row is hovered', () => {
  it(
    'should show its EQUIP inside the card and equip that outfit on a click',
    async () => {
      await ready()
      const panel = await evaluate<Box>(box(`document.querySelector('section')`))
      for (let column = 1; column <= 5; column++) {
        const n = column + 5
        await hover(n)
        const shown = await reveal(n)
        expect(shown.equipOpacity, `EQUIP of outfit ${n}`).toBe('1')
        expect(shown.equipHit, `EQUIP of outfit ${n}`).toBe(true)
        expect(
          Math.max(shown.frame.bottom, shown.equip.bottom),
          `outfit ${n} past the card`
        ).toBeLessThanOrEqual(panel.bottom)
        const above = await evaluate<Box>(box(card(column)))
        expect(shown.frame.top, `outfit ${n} over outfit ${column}`).toBeGreaterThanOrEqual(
          above.bottom
        )
      }
      const equip = await centerOf(`${card(6)}.querySelector('[aria-label="EQUIP"]')`)
      await hover(6)
      await click(equip.x, equip.y)
      expect(await events()).toEqual(['equip 6'])
    },
    TIMEOUT
  )

  it(
    'should keep EQUIP hidden and out of the pointer while no outfit is hovered',
    async () => {
      await ready()
      const shown = await reveal(6)
      expect(shown.equipOpacity).toBe('0')
      expect(shown.equipHit).toBe(false)
    },
    TIMEOUT
  )
})

describe('when only the first row holds saved outfits', () => {
  it(
    'should leave the empty slot below a hovered outfit uncovered',
    async () => {
      await ready({ rows: 'single' })
      await hover(1)
      const shown = await reveal(1)
      expect(shown.equipOpacity).toBe('1')
      const slot = `document.querySelector('[aria-label="Save outfit in slot 6"]')`
      const next = await evaluate<Box>(box(slot))
      expect(Math.max(shown.frame.bottom, shown.equip.bottom)).toBeLessThanOrEqual(next.top)
      // A point near the empty slot's top edge, where the hovered outfit's reveal reached.
      const x = (next.left + next.right) / 2
      const y = next.top + (next.bottom - next.top) * 0.05
      await click(x, y)
      expect(await events()).toEqual(['save 6'])
    },
    TIMEOUT
  )

  it(
    'should show SAVE OUTFIT on an empty slot the keyboard focuses',
    async () => {
      await ready({ rows: 'single' })
      const slot = `document.querySelector('[aria-label="Save outfit in slot 6"]')`
      const shown = `getComputedStyle(${slot}.querySelector('[class*="outfitSave"]')).display`
      expect(await evaluate<string>(shown)).toBe('none')
      // Each of the five saved outfits takes three stops: its card, its delete button and its EQUIP.
      for (let n = 0; n < 16; n++) await tab()
      await settle()
      expect(await evaluate<boolean>(`document.activeElement===${slot}`)).toBe(true)
      expect(await evaluate<string>(shown)).toBe('flex')
    },
    TIMEOUT
  )
})

describe('when the keyboard focus is on a saved outfit', () => {
  it(
    'should show its EQUIP without covering the outfit below',
    async () => {
      await ready()
      // Outfit 1's card button, its delete button, then its EQUIP.
      for (let n = 0; n < 3; n++) await tab()
      await settle()
      expect(
        await evaluate(`document.activeElement===${card(1)}.querySelector('[aria-label="EQUIP"]')`)
      ).toBe(true)
      const shown = await reveal(1)
      expect(shown.equipOpacity).toBe('1')
      const next = await evaluate<Box>(box(card(6)))
      expect(Math.max(shown.frame.bottom, shown.equip.bottom)).toBeLessThanOrEqual(next.top)
      expect(await reachable(deleteButton(6))).toEqual([true, true, true, true, true])
    },
    TIMEOUT
  )
})
