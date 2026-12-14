// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/hud-menus.tsx')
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
  End: ['End', 35],
  w: ['KeyW', 87, 'w']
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

// Two frames after the input, so React has committed what the key or the pointer changed, and its effects ran.
const settle = () =>
  evaluate('new Promise(r=>setTimeout(()=>requestAnimationFrame(()=>requestAnimationFrame(r)),30))')

/** The focused element's accessible label: its aria-label, else its text. */
const focused = () =>
  evaluate<string>(
    `(()=>{const a=document.activeElement;if(a==null||a===document.body)return 'body';return (a.getAttribute('aria-label')||a.textContent||'').trim()})()`
  )

const menuOpen = () => evaluate<boolean>("document.querySelector('[role=menu]')!=null")

async function center(selector: string) {
  const at = await evaluate<{ x: number; y: number } | null>(
    `(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(e==null)return null;const r=e.getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`
  )
  if (at == null) throw new Error(`nothing matches ${selector}`)
  return at
}

/** A mouse click, as a person makes it. */
async function click(selector: string) {
  const { x, y } = await center(selector)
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

/**
 * A screen reader's press, as Chrome dispatches it for one (Narrator's or NVDA's Enter in browse mode, UI Automation's
 * Invoke): pointer and mouse down and up, then a click that counts one click, with no input device behind it.
 */
async function assistivePress(selector: string) {
  await evaluate(`(()=>{const el=document.querySelector(${JSON.stringify(selector)});const r=el.getBoundingClientRect()
    const at={bubbles:true,cancelable:true,composed:true,clientX:r.left+r.width/2,clientY:r.top+r.height/2,button:0,buttons:1}
    el.dispatchEvent(new PointerEvent('pointerdown',{...at,pointerType:'mouse',isPrimary:true}))
    el.dispatchEvent(new MouseEvent('mousedown',at))
    el.dispatchEvent(new PointerEvent('pointerup',{...at,buttons:0,pointerType:'mouse',isPrimary:true}))
    el.dispatchEvent(new MouseEvent('mouseup',{...at,buttons:0}))
    el.dispatchEvent(new PointerEvent('click',{...at,detail:1,pointerType:'mouse',isPrimary:true}))})()`)
  await settle()
}

async function ready(view: 'chat' | 'gallery') {
  await browser.session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 1400, y: 10 })
  // The chat's settings (Auto-Translate) persist in the page's storage: each test starts from none.
  await browser.session.navigate(`${browser.origin}?view=${view}`)
  await evaluate('localStorage.clear()')
  await browser.session.navigate(`${browser.origin}?view=${view}`)
  await evaluate(
    `(async()=>{for(let n=0;n<200&&!document.querySelector(${JSON.stringify(view === 'chat' ? '[aria-label="Conversation options"]' : '[aria-label="Photo options"]')});n++)await new Promise(r=>setTimeout(r,20))})()`
  )
  await settle()
}

const KEBAB = '[aria-label="Conversation options"]'

// An idle chat's title bar takes no press until the pointer's hover has rendered (Chat.module.css).
async function clickKebab() {
  const { x, y } = await center(KEBAB)
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y })
  await expect
    .poll(
      () =>
        evaluate<boolean>(
          `document.elementFromPoint(${x},${y})?.closest(${JSON.stringify(KEBAB)}) != null`
        ),
      { timeout: 5_000, message: 'the options button never took the pointer' }
    )
    .toBe(true)
  await click(KEBAB)
}

describe('the chat conversation options from the keyboard', () => {
  beforeEach(() => ready('chat'), TIMEOUT)

  it(
    'should reach the options button with Tab while the chat is idle',
    async () => {
      await evaluate(
        "[...document.querySelectorAll('button')].find(b=>b.textContent==='Before').focus()"
      )
      const seen: string[] = []
      for (let n = 0; n < 6 && !seen.includes('Conversation options'); n++) {
        await press('Tab')
        seen.push(await focused())
      }
      expect(seen).toContain('Conversation options')
    },
    TIMEOUT
  )

  it(
    'should open on Enter with the focus on the first row, and move with the arrows, Home and End',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      expect(await focused()).toBe('Notification Ping')
      await press('ArrowDown')
      expect(await focused()).toBe('Auto-Translate')
      await press('ArrowDown')
      expect(await focused()).toBe('Delete Chat History')
      await press('ArrowDown')
      expect(await focused()).toBe('Notification Ping')
      await press('ArrowUp')
      expect(await focused()).toBe('Delete Chat History')
      await press('Home')
      expect(await focused()).toBe('Notification Ping')
      await press('End')
      expect(await focused()).toBe('Delete Chat History')
      // The arrows are the menu's: neither their keydown nor their keyup reaches the engine's camera keys.
      const heard = await evaluate<string[]>('window.engineKeys')
      expect(heard.filter((key) => /^(Arrow|Home|End)/.test(key))).toEqual([])
    },
    TIMEOUT
  )

  it(
    'should open on Space too, and keep a single Tab stop in the menu',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press(' ')
      expect(await focused()).toBe('Notification Ping')
      const stops = await evaluate<string[]>(
        "[...document.querySelectorAll('[role=menu] [tabindex=\"0\"],[role=menu] button:not([tabindex])')].map(e=>e.getAttribute('aria-label')||e.textContent)"
      )
      expect(stops).toEqual(['Notification Ping'])
    },
    TIMEOUT
  )

  it(
    'should keep Left and Right from the engine on rows that do nothing with them',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      await press('ArrowDown')
      await evaluate('window.engineKeys=[]')
      await press('ArrowLeft')
      await press('ArrowRight')
      expect(await focused()).toBe('Auto-Translate')
      expect(await evaluate<string[]>('window.engineKeys')).toEqual([])
    },
    TIMEOUT
  )

  it(
    'should turn to the Notification Ping page with Right and back with Left, and announce the checked option',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      await press('ArrowRight')
      expect(await focused()).toBe('Default')
      expect(await evaluate("document.activeElement.getAttribute('aria-checked')")).toBe('true')
      await press('ArrowLeft')
      expect(await focused()).toBe('Notification Ping')
    },
    TIMEOUT
  )

  it(
    'should toggle Auto-Translate with Space, keep the focus on its row and keep the key from the engine',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      await press('ArrowDown')
      expect(await focused()).toBe('Auto-Translate')
      expect(await evaluate("document.activeElement.getAttribute('aria-checked')")).toBe('false')
      await evaluate('window.engineKeys=[]')
      await press(' ')
      expect(await focused()).toBe('Auto-Translate')
      expect(await evaluate("document.activeElement.getAttribute('aria-checked')")).toBe('true')
      expect(await evaluate<string[]>('window.engineKeys')).toEqual([])
    },
    TIMEOUT
  )

  it(
    'should close on Cancel and give the focus back to the options button',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      await press('Escape')
      expect(await menuOpen()).toBe(false)
      expect(await focused()).toBe('Conversation options')
    },
    TIMEOUT
  )

  it(
    'should close on Tab and move the focus on from the options button',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      const next = await evaluate<string>(
        `(()=>{const all=[...document.querySelectorAll('button,textarea,[tabindex="0"]')].filter(e=>e.checkVisibility()&&e.tabIndex>=0);const at=all.indexOf(document.querySelector('${KEBAB}'));const n=all[at+1];return (n.getAttribute('aria-label')||n.textContent||n.tagName).trim()})()`
      )
      await press('Enter')
      await press('ArrowDown')
      await press('Tab')
      expect(await menuOpen()).toBe(false)
      expect(await focused()).toBe(next)
    },
    TIMEOUT
  )

  it(
    'should move the focus into the menu when a screen reader presses the options button',
    async () => {
      await assistivePress(KEBAB)
      expect(await menuOpen()).toBe(true)
      expect(await focused()).toBe('Notification Ping')
    },
    TIMEOUT
  )

  it(
    'should leave no focus after a pointer click opens the menu, nor after it turns the page',
    async () => {
      await clickKebab()
      expect(await menuOpen()).toBe(true)
      expect(await focused()).toBe('body')
      await click('[role=menuitem]')
      expect(await focused()).toBe('body')
      await press('w')
      expect(await evaluate("document.querySelector(':focus-visible')")).toBeNull()
    },
    TIMEOUT
  )

  it(
    'should leave no focus after a pointer click on the Auto-Translate row',
    async () => {
      await clickKebab()
      await click('[role=menuitemcheckbox]')
      expect(
        await evaluate(
          "document.querySelector('[role=menuitemcheckbox]').getAttribute('aria-checked')"
        )
      ).toBe('true')
      expect(await focused()).toBe('body')
    },
    TIMEOUT
  )

  it(
    'should toggle the Auto-Translate row once from a click on its switch, which takes no focus',
    async () => {
      await clickKebab()
      const { x, y } = await center('[role=menuitemcheckbox] input')
      expect(
        await evaluate<string | null>(
          `document.elementFromPoint(${x},${y})?.closest('[role=menuitemcheckbox]')?.getAttribute('role') ?? null`
        )
      ).toBe('menuitemcheckbox')
      expect(await evaluate<boolean>(`document.elementFromPoint(${x},${y}).matches('input')`)).toBe(
        false
      )
      await click('[role=menuitemcheckbox] input')
      expect(
        await evaluate(
          "document.querySelector('[role=menuitemcheckbox]').getAttribute('aria-checked')"
        )
      ).toBe('true')
      expect(await evaluate<boolean>("document.activeElement?.matches('input') ?? false")).toBe(
        false
      )
    },
    TIMEOUT
  )

  it(
    'should close on a press outside, opened from the keyboard',
    async () => {
      await evaluate(`document.querySelector('${KEBAB}').focus()`)
      await press('Enter')
      await browser.session.send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: 1200,
        y: 100
      })
      for (const type of ['mousePressed', 'mouseReleased'])
        await browser.session.send('Input.dispatchMouseEvent', {
          type,
          x: 1200,
          y: 100,
          button: 'left',
          clickCount: 1
        })
      await settle()
      expect(await menuOpen()).toBe(false)
    },
    TIMEOUT
  )
})

const PHOTO = '[aria-label="Photo options"]'

/** The way the keyboard reaches a photo's options: its button shows while the focus is in the photo's tile. */
async function tabToPhotoOptions() {
  await evaluate(`document.querySelector('[aria-label="Open photo"]').focus()`)
  await press('Tab')
  expect(await focused()).toBe('Photo options')
}

describe("the gallery's photo options from the keyboard", () => {
  beforeEach(() => ready('gallery'), TIMEOUT)

  it(
    'should open on Enter with the focus on the first row, and move with the arrows',
    async () => {
      await tabToPhotoOptions()
      await press('Enter')
      expect(await focused()).toBe('Set as Public')
      await press('ArrowDown')
      expect(await focused()).toBe('Share on X')
      await press('End')
      expect(await focused()).toBe('Delete')
      await press('ArrowDown')
      expect(await focused()).toBe('Set as Public')
    },
    TIMEOUT
  )

  it(
    'should close on Cancel with the focus back on the options button, and on Tab with the focus moving on',
    async () => {
      await tabToPhotoOptions()
      await press('Enter')
      await press('Escape')
      expect(await menuOpen()).toBe(false)
      expect(await focused()).toBe('Photo options')
      await press('Enter')
      await press('Tab')
      expect(await menuOpen()).toBe(false)
      expect(await focused()).toBe('After')
    },
    TIMEOUT
  )

  it(
    'should move the focus into the menu when a screen reader presses the options button',
    async () => {
      await tabToPhotoOptions()
      await assistivePress(PHOTO)
      expect(await menuOpen()).toBe(true)
      expect(await focused()).toBe('Set as Public')
    },
    TIMEOUT
  )

  it(
    'should leave no focus after a pointer click opens the menu',
    async () => {
      // The pointer shows the button by resting on the photo.
      const tile = await center('[aria-label="Open photo"]')
      await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...tile })
      await settle()
      await click(PHOTO)
      expect(await menuOpen()).toBe(true)
      expect(await focused()).toBe('body')
    },
    TIMEOUT
  )
})
