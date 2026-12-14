// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/tooltip-dark-bold-browser.tsx')

type Tip = {
  left: number
  right: number
  top: number
  bottom: number
  width: number
  background: string
  radius: string
  padding: string
  arrowWidth: number
  arrowRadius: string
  arrowCenter: number
  arrowMiddle: number
  anchorCenter: number
  anchorMiddle: number
} | null

const tip = async () => {
  const t = await browser.evaluate<Tip | 'unplaced'>(`(async()=>{
    await new Promise((r)=>requestAnimationFrame(()=>requestAnimationFrame(r)))
    // A tip is drawn hidden until it is placed (Tooltip.tsx).
    const find=()=>document.querySelector('[role="tooltip"]'), end=performance.now()+3000
    while(find()&&getComputedStyle(find()).visibility==='hidden'&&performance.now()<end) await new Promise((r)=>requestAnimationFrame(r))
    const t=find()
    if(!t) return null
    if(getComputedStyle(t).visibility==='hidden') return 'unplaced'
    const anchor=document.querySelector('[aria-describedby~="'+t.id+'"] button')
    const r=t.getBoundingClientRect(), a=anchor.getBoundingClientRect(), s=getComputedStyle(t), b=getComputedStyle(t,'::before')
    // The pointer's offsets are in the tip's own pixels: a scaled tip scales them too.
    const k=r.width/t.offsetWidth, arrowWidth=parseFloat(b.width), arrowHeight=parseFloat(b.height)
    return {left:r.left,right:r.right,top:r.top,bottom:r.bottom,width:r.width,background:s.backgroundColor,radius:s.borderRadius,padding:s.padding,
      arrowWidth,arrowRadius:b.borderRadius,arrowCenter:r.left+(parseFloat(b.left)+arrowWidth/2)*k,arrowMiddle:r.top+(parseFloat(b.top)+arrowHeight/2)*k,
      anchorCenter:a.left+a.width/2,anchorMiddle:a.top+a.height/2}
  })()`)
  if (t === 'unplaced') throw new Error('the tip was never placed')
  return t
}

const pointer = async (id: string) => {
  const point = await browser.evaluate<{ x: number; y: number }>(
    `(()=>{const r=document.getElementById(${JSON.stringify(id)}).getBoundingClientRect();return {x:r.left+r.width/2,y:r.top+r.height/2}})()`
  )
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...point })
}

const away = () =>
  browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 200, y: 390 })

beforeEach(async () => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width: 390,
    height: 400,
    deviceScaleFactor: 1,
    mobile: true
  })
  await browser.session.navigate(browser.origin)
  await browser.evaluate(
    `(async()=>{for(let n=0;n<100&&!document.getElementById('start');n++) await new Promise((r)=>setTimeout(r,20))})()`
  )
  await away()
})

describe('when the pointer rests on an anchor at the left edge of a 390px viewport', () => {
  it('should draw the dark-bold surface inside the viewport with its rounded pointer on the anchor', async () => {
    await pointer('start')
    const t = await tip()
    expect(t).not.toBeNull()
    expect(t!.left).toBeGreaterThanOrEqual(8)
    expect(t!.width).toBeLessThanOrEqual(240)
    expect(t!.background).toBe('rgb(22, 21, 24)')
    expect(t!.radius).toBe('12px')
    expect(t!.padding).toBe('16px 20px')
    expect(t!.arrowWidth).toBe(16)
    expect(t!.arrowRadius).toBe('4px')
    expect(Math.abs(t!.arrowCenter - t!.anchorCenter)).toBeLessThanOrEqual(1)
  })
})

describe('when the anchor is at the right edge and the tip opens below it', () => {
  it('should stay 8px inside the viewport and keep its pointer on the anchor', async () => {
    await pointer('end')
    const t = await tip()
    expect(t!.right).toBeLessThanOrEqual(382)
    expect(Math.abs(t!.arrowCenter - t!.anchorCenter)).toBeLessThanOrEqual(1)
  })
})

describe('when the tip has room on both sides', () => {
  it('should centre the tip and its pointer on the anchor', async () => {
    await pointer('center')
    const t = await tip()
    expect(Math.abs(t!.left + t!.width / 2 - t!.anchorCenter)).toBeLessThanOrEqual(1)
    expect(Math.abs(t!.arrowCenter - t!.anchorCenter)).toBeLessThanOrEqual(1)
  })
})

describe('when a tip beside its anchor is shifted down from the top edge', () => {
  it('should keep its pointer level with the anchor', async () => {
    await pointer('side')
    const t = await tip()
    expect(t!.top).toBeGreaterThanOrEqual(8)
    expect(t!.left).toBeGreaterThan(t!.anchorCenter)
    expect(Math.abs(t!.arrowMiddle - t!.anchorMiddle)).toBeLessThanOrEqual(1)
  })
})

describe('when a tip opens on the left of its anchor, as the chat rail does', () => {
  it('should centre the tip and its pointer on the anchor vertically', async () => {
    await pointer('rail')
    const t = await tip()
    expect(t!.right).toBeLessThan(t!.anchorCenter)
    expect(Math.abs((t!.top + t!.bottom) / 2 - t!.anchorMiddle)).toBeLessThanOrEqual(1)
    expect(Math.abs(t!.arrowMiddle - t!.anchorMiddle)).toBeLessThanOrEqual(1)
  })
})

describe('when the anchor is inside a scaled host, as in the Explorer HUD', () => {
  it('should draw the tip at the host scale, under its anchor, and follow a change of scale', async () => {
    await pointer('scaled')
    const half = await tip()
    // 20px of text plus 16px of padding above and below, at half size.
    expect(half!.bottom - half!.top).toBeCloseTo(26, 0)
    expect(Math.abs(half!.arrowCenter - half!.anchorCenter)).toBeLessThanOrEqual(1)
    const anchorBottom = await browser.evaluate<number>(
      `document.getElementById('scaled').getBoundingClientRect().bottom`
    )
    // The 12px gap, at half size.
    expect(half!.top - anchorBottom).toBeCloseTo(6, 0)

    await browser.evaluate(
      `(()=>{document.getElementById('host').style.transform='scale(0.75)'; window.dispatchEvent(new Event('resize'))})()`
    )
    const larger = await tip()
    expect(larger!.bottom - larger!.top).toBeCloseTo(39, 0)
    expect(Math.abs(larger!.arrowCenter - larger!.anchorCenter)).toBeLessThanOrEqual(1)
  })
})

describe('when the pointer leaves the anchor', () => {
  it('should close the tip', async () => {
    await pointer('center')
    expect(await tip()).not.toBeNull()
    await away()
    expect(await tip()).toBeNull()
  })
})

describe('when the anchor takes keyboard focus', () => {
  it('should open the tip and close it on Escape', async () => {
    await browser.evaluate(`document.getElementById('center').focus()`)
    expect(await tip()).not.toBeNull()
    for (const type of ['keyDown', 'keyUp'] as const)
      await browser.session.send('Input.dispatchKeyEvent', {
        type,
        key: 'Escape',
        code: 'Escape',
        windowsVirtualKeyCode: 27
      })
    expect(await tip()).toBeNull()
  })
})

describe('when the label is empty', () => {
  it('should open no tip on hover or focus', async () => {
    await pointer('empty')
    await browser.evaluate(`document.getElementById('empty').focus()`)
    expect(await tip()).toBeNull()
  })
})
