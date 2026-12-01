// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/menu-keyboard-browser.tsx')
const evaluate = browser.evaluate
const TIMEOUT = 60_000

const CODES: Record<string, [string, number, string?]> = {
  Tab: ['Tab', 9],
  Enter: ['Enter', 13, '\r'],
  ' ': ['Space', 32, ' '],
  Escape: ['Escape', 27],
  ArrowDown: ['ArrowDown', 40],
  ArrowUp: ['ArrowUp', 38],
  ArrowLeft: ['ArrowLeft', 37],
  ArrowRight: ['ArrowRight', 39],
  Home: ['Home', 36],
  End: ['End', 35]
}

async function press(key: string, { shift = false } = {}) {
  const [code, keyCode, text] = CODES[key]!
  for (const type of ['keyDown', 'keyUp'] as const)
    await browser.session.send('Input.dispatchKeyEvent', {
      type,
      key,
      code,
      windowsVirtualKeyCode: keyCode,
      modifiers: shift ? 8 : 0,
      text: type === 'keyDown' ? text : undefined
    })
  await settle()
}

const settle = () =>
  evaluate('new Promise(r=>setTimeout(()=>requestAnimationFrame(()=>requestAnimationFrame(r)),30))')

const focused = () =>
  evaluate<string>(
    `(()=>{const a=document.activeElement;if(a==null||a===document.body)return 'body';return (a.getAttribute('aria-label')||a.textContent||'').trim()})()`
  )

const menus = () => evaluate<number>("document.querySelectorAll('[role=menu]').length")

async function mouseClick(x: number, y: number) {
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
  for (const type of ['mousePressed', 'mouseReleased'])
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      x,
      y,
      button: 'left',
      clickCount: 1
    })
  await settle()
}

async function center(selector: string) {
  return evaluate<{ x: number; y: number }>(
    `(()=>{const r=[...document.querySelectorAll('button,[role^=menuitem]')].find(e=>e.textContent.trim()===${JSON.stringify(selector)}).getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`
  )
}

async function ready(menu: 'full' | 'single' = 'full') {
  await browser.session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1400, y: 880 })
  await browser.session.navigate(`${browser.origin}?menu=${menu}`)
  await evaluate(
    '(async()=>{for(let n=0;n<100&&!document.querySelector("[aria-haspopup=menu]");n++)await new Promise(r=>setTimeout(r,20))})()'
  )
}

const openFromKeyboard = async (key: 'Enter' | ' ' = 'Enter') => {
  await evaluate("document.querySelector('[aria-haspopup=menu]').focus()")
  await press(key)
}

describe('a menu opened from its button with the keyboard', () => {
  beforeEach(() => ready(), TIMEOUT)

  it.each(['Enter', ' '] as const)(
    'should move the focus to the first row when %j opens it',
    async (key) => {
      await openFromKeyboard(key)
      expect(await menus()).toBe(1)
      expect(await focused()).toBe('Set as Public')
    },
    TIMEOUT
  )

  it(
    'should move down and up past a disabled row, wrapping at both ends, and jump with Home and End',
    async () => {
      await openFromKeyboard()
      await press('ArrowDown')
      expect(await focused()).toBe('Share')
      await press('ArrowDown')
      expect(await focused()).toBe('Newest')
      await press('End')
      expect(await focused()).toBe('Delete')
      await press('ArrowDown')
      expect(await focused()).toBe('Set as Public')
      await press('ArrowUp')
      expect(await focused()).toBe('Delete')
      await press('Home')
      expect(await focused()).toBe('Set as Public')
    },
    TIMEOUT
  )

  it(
    'should keep one Tab stop in the menu, on the focused row',
    async () => {
      await openFromKeyboard()
      await press('ArrowDown')
      const stops = await evaluate<string[]>(
        "[...document.querySelectorAll('[role=menu] [role^=menuitem]')].filter(e=>e.tabIndex===0).map(e=>e.textContent.trim())"
      )
      expect(stops).toEqual(['Share'])
    },
    TIMEOUT
  )

  it(
    "should state each option's checked state and the switch's, and toggle the switch with Space",
    async () => {
      await openFromKeyboard()
      const checked = () =>
        evaluate<Record<string, string | null>>(
          "Object.fromEntries([...document.querySelectorAll('[role=menuitemradio],[role=menuitemcheckbox]')].map(e=>[e.getAttribute('aria-label')||e.textContent.trim(),e.getAttribute('aria-checked')]))"
        )
      expect(await checked()).toEqual({ 'Set as Public': 'false', Newest: 'true', Oldest: 'false' })
      await press(' ')
      expect(await focused()).toBe('Set as Public')
      expect((await checked())['Set as Public']).toBe('true')
      await press('Enter')
      expect((await checked())['Set as Public']).toBe('false')
    },
    TIMEOUT
  )

  it(
    "should open a row's list with Right, focusing its first item, and close it with Left or Escape back on the row",
    async () => {
      await openFromKeyboard()
      await press('ArrowDown')
      await press('ArrowRight')
      expect(await menus()).toBe(2)
      expect(await focused()).toBe('Share on X')
      await press('ArrowDown')
      expect(await focused()).toBe('Copy Link')
      await press('ArrowLeft')
      expect(await menus()).toBe(1)
      expect(await focused()).toBe('Share')
      await press('ArrowRight')
      await press('Escape')
      expect(await menus()).toBe(1)
      expect(await focused()).toBe('Share')
    },
    TIMEOUT
  )

  it(
    'should close on Escape with the focus back on its button',
    async () => {
      await openFromKeyboard()
      await press('ArrowDown')
      await press('Escape')
      expect(await menus()).toBe(0)
      expect(await focused()).toBe('Options')
    },
    TIMEOUT
  )

  it.each([
    [false, 'After'],
    [true, 'Before']
  ] as const)(
    'should close on Tab (shift %s) and move the focus on from its button',
    async (shift, next) => {
      await openFromKeyboard()
      await press('ArrowDown')
      await press('Tab', { shift })
      expect(await menus()).toBe(0)
      expect(await focused()).toBe(next)
    },
    TIMEOUT
  )

  it(
    'should close on a press outside, leaving the focus where the press put it',
    async () => {
      await openFromKeyboard()
      await mouseClick(1300, 800)
      expect(await menus()).toBe(0)
      expect(await focused()).toBe('body')
    },
    TIMEOUT
  )
})

describe('a menu of a single row', () => {
  beforeEach(() => ready('single'), TIMEOUT)

  it(
    'should keep the focus on its row with every arrow, Home and End',
    async () => {
      await openFromKeyboard()
      for (const key of ['ArrowDown', 'ArrowUp', 'Home', 'End']) {
        await press(key)
        expect(await focused()).toBe('Copy Link')
      }
    },
    TIMEOUT
  )
})

describe('a menu opened otherwise', () => {
  beforeEach(() => ready(), TIMEOUT)

  it(
    'should take no focus when the pointer opens it',
    async () => {
      const { x, y } = await center('Options')
      await mouseClick(x, y)
      expect(await menus()).toBe(1)
      expect(await evaluate("document.activeElement.closest('[role=menu]')")).toBeNull()
      expect(await evaluate("document.querySelector(':focus-visible')")).toBeNull()
    },
    TIMEOUT
  )

  it(
    'should move the focus to the first row when a screen reader presses its button',
    async () => {
      // As Chrome dispatches a press from assistive technology: a click that counts one click, with no input device.
      await evaluate(
        "document.querySelector('[aria-haspopup=menu]').dispatchEvent(new PointerEvent('click',{bubbles:true,cancelable:true,detail:1,pointerType:'mouse'}))"
      )
      await settle()
      expect(await focused()).toBe('Set as Public')
    },
    TIMEOUT
  )

  it(
    'should run no action for a disabled row',
    async () => {
      const { x, y } = await center('Options')
      await mouseClick(x, y)
      const row = await center('Download')
      await mouseClick(row.x, row.y)
      expect(await evaluate<string[]>('window.menuEvents')).toEqual([])
      expect(
        await evaluate(
          "document.querySelector('[role=menuitem][aria-disabled=true],[role=menuitem]:disabled')?.textContent"
        )
      ).toBe('Download')
    },
    TIMEOUT
  )
})
