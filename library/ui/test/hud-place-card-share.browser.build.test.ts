// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/place-card-share.tsx')
const evaluate = browser.evaluate
const TIMEOUT = 60_000
const SHARE = '#card [aria-label="Share"]'

// Two frames after the input, so React has committed what the pointer changed, and its effects ran.
const settle = () =>
  evaluate('new Promise(r=>setTimeout(()=>requestAnimationFrame(()=>requestAnimationFrame(r)),30))')

async function center(selector: string) {
  return evaluate<{ x: number; y: number }>(
    `(()=>{const r=document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()`
  )
}

async function moveTo(point: { x: number; y: number }) {
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
  await settle()
}

// Over the card first: its actions move into place as it shows them.
async function click(selector: string) {
  await moveTo(await center('#card'))
  const point = await center(selector)
  await moveTo(point)
  for (const type of ['mousePressed', 'mouseReleased'])
    await browser.session.send('Input.dispatchMouseEvent', {
      type,
      ...point,
      button: 'left',
      clickCount: 1
    })
  await settle()
}

const menu = () =>
  evaluate<{
    left: number
    right: number
    top: number
    bottom: number
    width: number
    height: number
    rows: string[]
  } | null>(`(()=>{
    const m=document.querySelector('[role=menu]')
    if(!m) return null
    const r=m.getBoundingClientRect()
    return {left:r.left,right:r.right,top:r.top,bottom:r.bottom,width:innerWidth,height:innerHeight,rows:[...m.querySelectorAll('[role=menuitem]')].map(i=>i.textContent.trim())}
  })()`)

// The cover's height: shorter while the card shows its actions.
const cover = () =>
  evaluate<number>("Math.round(document.querySelector('#card img').getBoundingClientRect().height)")

describe('when Share opens from a Places card in the right-most column', () => {
  beforeEach(async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.send('Emulation.setEmulatedMedia', {
      features: [{ name: 'prefers-reduced-motion', value: 'reduce' }]
    })
    await moveTo({ x: 10, y: 890 })
    await browser.session.navigate(browser.origin)
    await evaluate(
      `(async()=>{for(let n=0;n<200&&!document.querySelector(${JSON.stringify(SHARE)});n++)await new Promise(r=>setTimeout(r,20))})()`
    )
    await settle()
  }, TIMEOUT)

  it(
    'should open the whole menu inside the window',
    async () => {
      await click(SHARE)
      const open = await menu()
      expect(open?.rows).toEqual(['Share on X', 'Copy link'])
      expect(open!.left).toBeGreaterThanOrEqual(0)
      expect(open!.right).toBeLessThanOrEqual(open!.width)
      expect(open!.bottom).toBeLessThanOrEqual(open!.height)
    },
    TIMEOUT
  )

  it(
    "should keep the card's actions shown while the pointer is on the menu, and hide them once it closes",
    async () => {
      const rest = await cover()
      await click(SHARE)
      const revealed = await cover()
      expect(revealed).toBeLessThan(rest)
      expect(
        await evaluate<string>(
          `document.querySelector(${JSON.stringify(SHARE)}).getAttribute('aria-expanded')`
        )
      ).toBe('true')

      // The menu takes the pointer from the card: the card keeps its actions, and Share where it was.
      const row = await evaluate<{ x: number; y: number }>(
        "(()=>{const r=document.querySelector('[role=menuitem]').getBoundingClientRect();return{x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)}})()"
      )
      await moveTo(row)
      // Neither the pointer nor the focus is in the card any more: only the open menu keeps its actions shown.
      expect(
        await evaluate<{ hovered: boolean; focused: boolean }>(
          `(()=>{const card=document.querySelector('#card');return{hovered:card.matches(':hover'),focused:card.contains(document.activeElement)}})()`
        )
      ).toEqual({ hovered: false, focused: false })
      expect(await cover()).toBe(revealed)
      expect(await menu()).not.toBeNull()

      // A press outside closes the menu and gives the focus back to Share, which keeps the actions shown as a
      // keyboard focus does; once the focus leaves the card, it rests again.
      await moveTo({ x: 10, y: 890 })
      for (const type of ['mousePressed', 'mouseReleased'])
        await browser.session.send('Input.dispatchMouseEvent', {
          type,
          x: 10,
          y: 890,
          button: 'left',
          clickCount: 1
        })
      await settle()
      expect(await menu()).toBeNull()
      expect(
        await evaluate<{ expanded: string | null; focused: boolean }>(
          `(()=>{const share=document.querySelector(${JSON.stringify(SHARE)});return{expanded:share.getAttribute('aria-expanded'),focused:document.activeElement===share}})()`
        )
      ).toEqual({ expanded: 'false', focused: true })
      await evaluate('document.activeElement.blur()')
      await settle()
      expect(await cover()).toBe(rest)
    },
    TIMEOUT
  )
})
