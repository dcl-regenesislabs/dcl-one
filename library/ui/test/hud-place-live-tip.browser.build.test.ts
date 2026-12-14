// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/place-live-tip.tsx')

type Tip = {
  height: number
  ownHeight: number
  anchorScale: number
  uiScale: number
  arrowCenter: number
  anchorCenter: number
  onTop: boolean
} | null

const resize = (width: number, height: number) =>
  browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height,
    deviceScaleFactor: 1,
    mobile: false
  })
const tip = () =>
  browser.evaluate<Tip>(`(async()=>{
    await new Promise((r)=>requestAnimationFrame(()=>requestAnimationFrame(r)))
    const t=document.querySelector('[role="tooltip"]')
    if(!t) return null
    const live=document.querySelector('[aria-label^="Live: "]'), a=live.getBoundingClientRect(), r=t.getBoundingClientRect(), b=getComputedStyle(t,'::before')
    const k=r.width/t.offsetWidth
    // The tip lets the pointer through; take it once to ask what is drawn on top at its centre.
    t.style.pointerEvents='auto'
    const hit=document.elementFromPoint(r.left+r.width/2, r.top+r.height/2)
    t.style.pointerEvents=''
    return {height:r.height, ownHeight:t.offsetHeight, anchorScale:a.width/live.offsetWidth, uiScale:Number(getComputedStyle(document.documentElement).getPropertyValue('--ui-scale')), arrowCenter:r.left+(parseFloat(b.left)+parseFloat(b.width)/2)*k,
      anchorCenter:a.left+a.width/2, onTop:t.contains(hit)}
  })()`)

// Keyboard focus keeps the tip open while the window resizes under a still pointer.
const focusLive = () =>
  browser.evaluate(`(async()=>{
    for (let n = 0; n < 150 && !document.querySelector('[aria-label^="Live: "]'); n++) await new Promise((r) => setTimeout(r, 20))
    // The popup scales in: focus the badge once it has settled.
    await Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined)))
    document.querySelector('[aria-label^="Live: "]').focus()
  })()`)

describe('when the place detail of a live place opens in a HUD scaled to the window', () => {
  it('should draw the live event tip at the HUD scale, on its badge and above the popup, and follow a resize', async () => {
    // A page that does not have the window's focus fires no focus events.
    await browser.session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
    await resize(1280, 720)
    await browser.session.navigate(browser.origin)
    await focusLive()
    const small = await tip()
    expect(small).not.toBeNull()
    expect(small!.uiScale).toBeCloseTo(2 / 3, 3)
    expect(small!.anchorScale).toBeCloseTo(2 / 3, 1)
    expect(small!.height).toBeCloseTo(small!.ownHeight * small!.uiScale, 0)
    expect(Math.abs(small!.arrowCenter - small!.anchorCenter)).toBeLessThanOrEqual(1)
    expect(small!.onTop).toBe(true)

    // One resize event: the host writes the new scale in its next frame, after which the tip must follow it.
    await resize(1920, 1080)
    const full = await tip()
    expect(full!.anchorScale).toBeCloseTo(1, 1)
    expect(full!.uiScale).toBe(1)
    expect(full!.height).toBeCloseTo(full!.ownHeight * full!.uiScale, 0)
    expect(Math.abs(full!.arrowCenter - full!.anchorCenter)).toBeLessThanOrEqual(1)
    expect(full!.onTop).toBe(true)
  })
})
