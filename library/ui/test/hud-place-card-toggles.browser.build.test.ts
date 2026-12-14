// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/place-card-toggles.tsx')
const evaluate = browser.evaluate
const TIMEOUT = 60_000
const LIKE = '#card [aria-label="Like"]'
const DISLIKE = '#card [aria-label="Dislike"]'
const FAVORITE = '#card [aria-label="Favorite"]'
const REST = 'rgba(255, 255, 255, 0.1)'
const HOVER = 'rgba(255, 255, 255, 0.2)'

const settle = () =>
  evaluate('new Promise(r=>setTimeout(()=>requestAnimationFrame(()=>requestAnimationFrame(r)),30))')

const center = (selector: string) =>
  evaluate<{ x: number; y: number }>(
    `(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`
  )

async function moveTo(point: { x: number; y: number }) {
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
  await settle()
}

// Over the card first: its actions move into place as it shows them.
async function hover(selector: string) {
  await moveTo(await center('#card'))
  await moveTo(await center(selector))
}

// A key press first, so a scripted focus counts as a keyboard focus (:focus-visible).
async function keyboard() {
  await browser.session.send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    key: 'Shift',
    code: 'ShiftLeft',
    windowsVirtualKeyCode: 16
  })
  await browser.session.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key: 'Shift',
    code: 'ShiftLeft',
    windowsVirtualKeyCode: 16
  })
}

const look = (selector: string) =>
  evaluate<{ pressed: string | null; disabled: boolean; fill: string; outline: string }>(
    `(()=>{const b=document.querySelector(${JSON.stringify(selector)}),c=getComputedStyle(b);return{pressed:b.getAttribute('aria-pressed'),disabled:b.disabled,fill:c.backgroundColor,outline:c.outlineStyle+' '+c.outlineWidth}})()`
  )

async function open(touch = false) {
  await browser.session.send(
    'Emulation.setTouchEmulationEnabled',
    touch ? { enabled: true, maxTouchPoints: 1 } : { enabled: false }
  )
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height: 900,
    deviceScaleFactor: 1,
    mobile: touch
  })
  await browser.session.send('Emulation.setEmulatedMedia', {
    features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
  })
  await moveTo({ x: 10, y: 890 })
  await browser.session.navigate(browser.origin)
  await evaluate(
    `(async()=>{for(let n=0;n<200&&!document.querySelector(${JSON.stringify(LIKE)});n++)await new Promise(r=>setTimeout(r,20))})()`
  )
  await settle()
}

describe("when the pointer is on a Places card's vote toggles", () => {
  beforeEach(() => open(), TIMEOUT)

  it(
    'should fill a selected toggle on hover as it fills an unselected one, and rest at the shared fill',
    async () => {
      await hover(DISLIKE)
      expect(await look(DISLIKE)).toMatchObject({ pressed: 'false', fill: HOVER })
      await hover(LIKE)
      expect(await look(LIKE)).toMatchObject({ pressed: 'true', fill: HOVER })
      await hover(FAVORITE)
      expect(await look(FAVORITE)).toMatchObject({ pressed: 'true', fill: HOVER })
      expect(await look(LIKE)).toMatchObject({ pressed: 'true', fill: REST })
    },
    TIMEOUT
  )

  it(
    'should give a disabled selected toggle no hover fill while its vote is in flight',
    async () => {
      await hover(DISLIKE)
      const point = await center(DISLIKE)
      for (const type of ['mousePressed', 'mouseReleased'])
        await browser.session.send('Input.dispatchMouseEvent', {
          type,
          ...point,
          button: 'left',
          clickCount: 1
        })
      await settle()
      // the dislike in flight shows as selected and holds both vote toggles
      expect(await look(DISLIKE)).toMatchObject({ pressed: 'true', disabled: true })
      expect(await look(LIKE)).toMatchObject({ pressed: 'false', disabled: true })
      await moveTo(await center(DISLIKE))
      expect(await look(DISLIKE)).toMatchObject({ disabled: true, fill: REST })
    },
    TIMEOUT
  )

  it(
    'should give a keyboard focus the hover fill and the outline, selected or not',
    async () => {
      await moveTo({ x: 10, y: 890 })
      await keyboard()
      for (const [selector, pressed] of [
        [LIKE, 'true'],
        [DISLIKE, 'false'],
        [FAVORITE, 'true']
      ] as const) {
        await evaluate(`document.querySelector(${JSON.stringify(selector)}).focus()`)
        await settle()
        expect(await evaluate<boolean>(`document.activeElement.matches(':focus-visible')`)).toBe(
          true
        )
        expect(await look(selector)).toMatchObject({ pressed, fill: HOVER, outline: 'solid 2px' })
      }
    },
    TIMEOUT
  )

  it(
    'should give a disabled toggle no focus and no fill while its vote is in flight',
    async () => {
      await hover(DISLIKE)
      const point = await center(DISLIKE)
      for (const type of ['mousePressed', 'mouseReleased'])
        await browser.session.send('Input.dispatchMouseEvent', {
          type,
          ...point,
          button: 'left',
          clickCount: 1
        })
      await moveTo({ x: 10, y: 890 })
      await keyboard()
      await evaluate(`document.querySelector(${JSON.stringify(LIKE)}).focus()`)
      await settle()
      expect(
        await evaluate<boolean>(
          `document.activeElement === document.querySelector(${JSON.stringify(LIKE)})`
        )
      ).toBe(false)
      expect(await look(LIKE)).toMatchObject({ disabled: true, fill: REST })
    },
    TIMEOUT
  )
})

describe("when a touch taps a Places card's selected toggle", () => {
  beforeEach(() => open(true), TIMEOUT)

  it(
    'should still give a keyboard focus the hover fill on a pointer that cannot hover',
    async () => {
      expect(await evaluate<boolean>(`matchMedia('(hover: hover)').matches`)).toBe(false)
      await keyboard()
      await evaluate(`document.querySelector(${JSON.stringify(LIKE)}).focus()`)
      await settle()
      expect(await look(LIKE)).toMatchObject({ pressed: 'true', fill: HOVER, outline: 'solid 2px' })
    },
    TIMEOUT
  )

  it(
    'should leave no hover fill behind on the toggle',
    async () => {
      expect(await evaluate<boolean>(`matchMedia('(hover: hover)').matches`)).toBe(false)
      const point = await center(FAVORITE)
      await browser.session.send('Input.dispatchTouchEvent', {
        type: 'touchStart',
        touchPoints: [point]
      })
      await browser.session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
      await settle()
      await settle()
      // the favourite answered: the toggle is enabled again, and still under the last touch
      expect(
        await evaluate<boolean>(
          `document.querySelector(${JSON.stringify(FAVORITE)}).matches(':hover')`
        )
      ).toBe(true)
      expect(await look(FAVORITE)).toMatchObject({ pressed: 'false', disabled: false, fill: REST })
    },
    TIMEOUT
  )
})
