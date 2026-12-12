// @vitest-environment node
import { afterEach, describe, expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const b = productionBrowser('test/consumer/jump-share-browser.tsx')

type Rect = { left: number; right: number; top: number; bottom: number }

const key = async (key: string, code: string, windowsVirtualKeyCode: number, text?: string) => {
  // Enter presses a button only with its text, as a real key does.
  await b.session.send('Input.dispatchKeyEvent', {
    type: text ? 'keyDown' : 'rawKeyDown',
    key,
    code,
    windowsVirtualKeyCode,
    text
  })
  await b.session.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key,
    code,
    windowsVirtualKeyCode
  })
}
const frame = () => b.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))')
const rect = (selector: string) =>
  b.evaluate<Rect | null>(
    `(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)return null;const r=e.getBoundingClientRect();return{left:r.left,right:r.right,top:r.top,bottom:r.bottom}})()`
  )
const corners = () =>
  b.evaluate<boolean[]>(
    `(()=>{const m=document.querySelector('[role="menu"]'),r=m.getBoundingClientRect();return [[r.left+12,r.top+12],[r.right-12,r.top+12],[r.left+12,r.bottom-12],[r.right-12,r.bottom-12]].map(([x,y])=>{const e=document.elementFromPoint(x,y);return e===m||m.contains(e)})})()`
  )
const focused = () =>
  b.evaluate<string | null>(
    `document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.textContent ?? null`
  )

async function load(height: number) {
  await b.session.send('Emulation.setDeviceMetricsOverride', {
    width: 1440,
    height,
    deviceScaleFactor: 1,
    mobile: false
  })
  const errorStart = b.session.runtimeErrors.length
  await b.session.navigate(b.origin)
  await waitForFixture(
    'Jump share fixture',
    () =>
      b.evaluate<boolean>(
        `Boolean(document.querySelector('[aria-label="Share"]')?.getBoundingClientRect().width)`
      ),
    Boolean,
    frame,
    () => b.session.runtimeErrors.slice(errorStart)
  )
}

describe("when the jump page's event Share is opened from the keyboard", () => {
  afterEach(async () => {
    await b.session.send('Emulation.clearDeviceMetricsOverride')
  })

  it('should open the Share menu under the button, on screen, focus its first entry and give the focus back on Escape', async () => {
    await load(900)
    await b.evaluate(`document.querySelector('[aria-label="Share"]').focus()`)
    await key('Enter', 'Enter', 13, '\r')
    await frame()
    const button = await rect('[aria-label="Share"]')
    const menu = await rect('[role="menu"]')
    expect(menu).not.toBeNull()
    expect(
      await b.evaluate<string>(
        `document.querySelector('[aria-label="Share"]').getAttribute('aria-expanded')`
      )
    ).toBe('true')
    expect(
      await b.evaluate<string[]>(
        `Array.from(document.querySelectorAll('[role="menuitem"]'),e=>e.textContent.trim())`
      )
    ).toEqual(['Share on X', 'Copy link'])
    expect(await focused()).toBe('Share on X')
    // below its button, at its left, inside the viewport
    expect(Math.round(menu!.top)).toBe(Math.round(button!.bottom + 4))
    expect(Math.round(menu!.left)).toBe(Math.round(button!.left))
    expect(menu!.right).toBeLessThanOrEqual(1440)
    expect(menu!.bottom).toBeLessThanOrEqual(900)
    // drawn whole over the card, which clips its own overflow: its corners are the menu's
    expect(await corners()).toEqual([true, true, true, true])
    await key('Escape', 'Escape', 27)
    await frame()
    expect(await rect('[role="menu"]')).toBeNull()
    expect(await focused()).toBe('Share')
  })

  it('should open it above the button, leaving the button uncovered, where the window has no room below, and close it when the page scrolls', async () => {
    await load(900)
    const bottom = (await rect('[aria-label="Share"]'))!.bottom
    await load(Math.ceil(bottom) + 24)
    // room for the page to scroll, below the card
    await b.evaluate(`document.body.style.paddingBottom = '400px'`)
    await b.evaluate(`document.querySelector('[aria-label="Share"]').focus()`)
    await key('Enter', 'Enter', 13, '\r')
    await frame()
    const button = (await rect('[aria-label="Share"]'))!
    const menu = (await rect('[role="menu"]'))!
    expect(Math.round(menu.bottom)).toBe(Math.round(button.top - 4))
    expect(menu.top).toBeGreaterThanOrEqual(0)
    expect(await corners()).toEqual([true, true, true, true])
    expect(
      await b.evaluate<boolean>(
        `(()=>{const s=document.querySelector('[aria-label="Share"]'),r=s.getBoundingClientRect();return s.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2))})()`
      )
    ).toBe(true)
    await b.evaluate('window.scrollBy(0, 40)')
    await frame()
    await frame()
    expect(await b.evaluate<number>('window.scrollY')).toBe(40)
    expect(await rect('[role="menu"]')).toBeNull()
  })
})
