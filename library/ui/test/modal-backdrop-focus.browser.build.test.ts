// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/modal-backdrop-focus-browser.tsx')

type Focus = { id: string; ring: boolean; outline: string }

// Two frames after the input, so the browser has applied what the pointer or key changed.
const focus = () =>
  browser.evaluate<Focus>(`new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>{
    const el=document.activeElement
    resolve({id:el?.id??'',ring:el!=null&&el!==document.body&&el.matches(':focus-visible'),outline:el?getComputedStyle(el).outlineStyle:''})
  })))`)

async function key(name: string, code: string, keyCode: number, text?: string) {
  await browser.session.send('Input.dispatchKeyEvent', {
    type: 'rawKeyDown',
    key: name,
    code,
    windowsVirtualKeyCode: keyCode
  })
  if (text)
    await browser.session.send('Input.dispatchKeyEvent', { type: 'char', key: name, code, text })
  await browser.session.send('Input.dispatchKeyEvent', {
    type: 'keyUp',
    key: name,
    code,
    windowsVirtualKeyCode: keyCode
  })
}

async function press(id: string) {
  const { x, y } = await browser.evaluate<{ x: number; y: number }>(
    `(()=>{const r=document.getElementById(${JSON.stringify(id)}).getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`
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
    '(async()=>{for(let n=0;n<100&&document.activeElement?.id!=="scrim";n++)await new Promise(r=>setTimeout(r,20))})()'
  )
})

describe('a scrim that holds the focus of the dialog on it', () => {
  it('should draw no focus ring when a key is pressed after a press on the dialog that lands on no control', async () => {
    await press('title')
    await key('w', 'KeyW', 87, 'w')
    const after = await focus()
    // The press leaves the focus on the scrim, the nearest focusable element, and the key makes it the keyboard's.
    expect(after).toMatchObject({ id: 'scrim', ring: true })
    expect(after.outline).toBe('none')
    expect(browser.session.runtimeErrors).toEqual([])
  })

  it('should draw no focus ring when a key is pressed while the scrim holds the focus it took as the dialog opened', async () => {
    await key('w', 'KeyW', 87, 'w')
    const after = await focus()
    expect(after).toMatchObject({ id: 'scrim', ring: true })
    expect(after.outline).toBe('none')
  })

  it("should keep the keyboard's ring on the control that Tab moves the focus to", async () => {
    await key('Tab', 'Tab', 9)
    const after = await focus()
    expect(after).toMatchObject({ id: 'action', ring: true })
    expect(after.outline).not.toBe('none')
  })
})
