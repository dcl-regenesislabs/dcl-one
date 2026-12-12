// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

// Chrome takes the focus off a button the moment it gets `disabled`, which jsdom does not; this suite checks the
// All Events date bar in Chrome itself.
const browser = productionBrowser('test/consumer/all-events-dates-browser.tsx')

const PREVIOUS = 'Navigate to previous dates'
const NEXT = 'Navigate to next dates'

type State = {
  /** The focused control's name, or `body`. */
  focused: string
  focusVisible: boolean
  /** The first day the bar shows. */
  first: string | null
  previous: boolean
  next: boolean
}

// Two frames after the input, so React has committed.
const read = () =>
  browser.evaluate<State>(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>{
    const enabled=(name)=>!document.querySelector('button[aria-label="'+name+'"]').disabled
    const active=document.activeElement
    resolve({
      focused:active===document.body?'body':active.getAttribute('aria-label'),
      focusVisible:active.matches(':focus-visible'),
      first:document.querySelector('nav li')?.textContent??null,
      previous:enabled(${JSON.stringify(PREVIOUS)}),
      next:enabled(${JSON.stringify(NEXT)})
    })
  })))`)

const keys = { Tab: 9, Enter: 13 } as const
async function press(name: keyof typeof keys) {
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key: name,
      code: name,
      windowsVirtualKeyCode: keys[name],
      text: type === 'keyDown' && name === 'Enter' ? '\r' : undefined
    })
}

/** Tabs from the field before the bar to the arrow named `name`. */
async function tabTo(name: string) {
  await browser.evaluate(`document.querySelector('input[aria-label=Before]').focus()`)
  for (let n = 0; n < 10; n++) {
    await press('Tab')
    const at = await browser.evaluate<boolean>(
      `document.activeElement?.getAttribute('aria-label')===${JSON.stringify(name)}`
    )
    if (at) return
  }
  throw new Error(`Tab never reached ${name}`)
}

async function click(name: string) {
  const { x, y } = await browser.evaluate<{ x: number; y: number }>(
    `(()=>{const box=document.querySelector('button[aria-label="${name}"]').getBoundingClientRect();return{x:Math.round(box.left+box.width/2),y:Math.round(box.top+box.height/2)}})()`
  )
  for (const type of ['mousePressed', 'mouseReleased'] as const)
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1
    })
}

beforeEach(async () => {
  await browser.session.navigate(browser.origin)
  await browser.evaluate(
    `(async()=>{for(let n=0;n<100&&!document.querySelector('nav li');n++)await new Promise(r=>setTimeout(r,20));await document.fonts.ready})()`
  )
})

describe('All Events date bar in Chrome, where a button loses the focus the moment it is disabled', () => {
  describe('when the arrow that gets disabled has the keyboard focus', () => {
    it('should move the focus from Previous to Next when the bar is back on its first days', async () => {
      await tabTo(NEXT)
      await press('Enter')
      expect((await read()).first).toBe('Day 5Day 5')
      await tabTo(PREVIOUS)
      await press('Enter')
      expect(await read()).toMatchObject({
        first: 'Day 0Day 0',
        previous: false,
        next: true,
        focused: NEXT,
        focusVisible: true
      })
      expect(browser.session.runtimeErrors).toEqual([])
    })

    it('should move the focus from Next to Previous on the last days', async () => {
      await tabTo(NEXT)
      await press('Enter')
      await press('Enter')
      expect(await read()).toMatchObject({
        first: 'Day 10Day 10',
        next: false,
        previous: true,
        focused: PREVIOUS,
        focusVisible: true
      })
    })

    it('should keep the focus on the arrow while it stays enabled', async () => {
      await tabTo(NEXT)
      await press('Enter')
      expect(await read()).toMatchObject({ first: 'Day 5Day 5', focused: NEXT, focusVisible: true })
    })
  })

  describe('when a screen reader presses the focused arrow that gets disabled', () => {
    it('should move the focus to the other arrow', async () => {
      await tabTo(NEXT)
      await press('Enter')
      await tabTo(PREVIOUS)
      // Chrome dispatches a screen reader's press as a click that counts one, with no input device behind it.
      await browser.evaluate(
        `document.querySelector('button[aria-label="${PREVIOUS}"]').dispatchEvent(new MouseEvent('click',{bubbles:true,cancelable:true,detail:1,sourceCapabilities:null}))`
      )
      expect(await read()).toMatchObject({ first: 'Day 0Day 0', previous: false, focused: NEXT })
    })
  })

  describe('when the arrow the keyboard focused is then clicked with the pointer', () => {
    it('should not move the focus to the other arrow', async () => {
      await tabTo(NEXT)
      await press('Enter')
      await tabTo(PREVIOUS)
      await click(PREVIOUS)
      const state = await read()
      expect(state).toMatchObject({ first: 'Day 0Day 0', previous: false })
      expect(state.focused).not.toBe(NEXT)
    })
  })

  describe('when the arrow is clicked with the pointer', () => {
    it('should not move the focus to the other arrow', async () => {
      await click(NEXT)
      expect((await read()).first).toBe('Day 5Day 5')
      await click(PREVIOUS)
      const state = await read()
      expect(state).toMatchObject({ first: 'Day 0Day 0', previous: false })
      expect(state.focused).not.toBe(NEXT)
      expect(state.focusVisible).toBe(false)
    })
  })
})
