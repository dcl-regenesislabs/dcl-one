// @vitest-environment node
import { beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/scroll-thumb-browser.tsx')

type Thumb = {
  scrollTop: number
  max: number
  track: { x: number; y: number; width: number; height: number; pointerEvents: string }
  pill: { x: number; y: number; width: number; height: number; visibility: string }
}

const thumb = (id: string) =>
  browser.evaluate<Thumb>(`(async()=>{
    for (let n = 0; n < 100 && !document.querySelector('#${id} [aria-hidden="true"]'); n++) await new Promise((r) => setTimeout(r, 20))
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
    const scroller = document.querySelector('#${id} .scroller')
    const track = document.querySelector('#${id} [aria-hidden="true"]')
    const pill = track.firstElementChild
    const t = track.getBoundingClientRect(), p = pill.getBoundingClientRect()
    return {
      scrollTop: scroller.scrollTop,
      max: scroller.scrollHeight - scroller.clientHeight,
      track: { x: t.x, y: t.y, width: t.width, height: t.height, pointerEvents: getComputedStyle(track).pointerEvents },
      pill: { x: p.x, y: p.y, width: p.width, height: p.height, visibility: getComputedStyle(pill).visibility }
    }
  })()`)

const mouse = (type: 'mousePressed' | 'mouseMoved' | 'mouseReleased', x: number, y: number) =>
  browser.session.send('Input.dispatchMouseEvent', {
    type,
    x,
    y,
    button: 'left',
    buttons: type === 'mouseReleased' ? 0 : 1,
    clickCount: type === 'mouseMoved' ? 0 : 1
  })

beforeEach(async () => {
  await browser.session.navigate(browser.origin)
})

describe('when the web and dark tones render beside a scroller with more content than it shows', () => {
  it('should draw a 6px web pill and a 16px dark pill, proportional to the part in view', async () => {
    const web = await thumb('web')
    const dark = await thumb('dark')
    expect(web.pill.visibility).toBe('visible')
    expect([web.track.width, web.pill.width]).toEqual([6, 6])
    expect([dark.track.width, dark.pill.width]).toEqual([16, 16])
    // 200px in view of 800px on a 200px track.
    expect(web.pill.height).toBe(50)
  })
})

describe('when the pill is dragged', () => {
  it('should scroll the content by the same share of its travel, and stop at the end', async () => {
    const before = await thumb('web')
    const x = before.pill.x + before.pill.width / 2
    const y = before.pill.y + before.pill.height / 2
    await mouse('mousePressed', x, y)
    await mouse('mouseMoved', x, y + 50)
    const half = await thumb('web')
    // 50px of a 150px travel is a third of the 600px of hidden content.
    expect(half.scrollTop).toBe(200)
    expect(half.pill.y - before.pill.y).toBe(50)
    await mouse('mouseMoved', x, y + 400)
    await mouse('mouseReleased', x, y + 400)
    const end = await thumb('web')
    expect(end.scrollTop).toBe(end.max)
    expect(end.pill.y + end.pill.height).toBe(end.track.y + end.track.height)
  })
})

describe('when the scroller is scrolled by the keyboard', () => {
  it('should move the pill to match', async () => {
    await browser.evaluate(`(document.querySelector('#web .scroller').focus(), true)`)
    for (const type of ['keyDown', 'keyUp'] as const)
      await browser.session.send('Input.dispatchKeyEvent', {
        type,
        key: 'End',
        code: 'End',
        windowsVirtualKeyCode: 35
      })
    await browser.evaluate(`new Promise((r) => setTimeout(r, 300))`)
    const end = await thumb('web')
    expect(end.scrollTop).toBe(end.max)
    expect(end.pill.y + end.pill.height).toBe(end.track.y + end.track.height)
  })
})

describe('when everything fits', () => {
  it('should hide the pill and let a press through its track', async () => {
    const fits = await thumb('fits')
    expect(fits.max).toBe(0)
    expect(fits.pill.visibility).toBe('hidden')
    expect(fits.track.pointerEvents).toBe('none')
  })
})

describe('when a Modal holds more than the screen', () => {
  it('should draw its own scrollbar 6px wide', async () => {
    await browser.session.navigate(`${browser.origin}?modal`)
    const gutter = await browser.evaluate<number>(`(async()=>{
      for (let n = 0; n < 100 && !document.querySelector('dialog[open]'); n++) await new Promise((r) => setTimeout(r, 20))
      const dialog = document.querySelector('dialog[open]')
      return dialog.offsetWidth - dialog.clientWidth
    })()`)
    expect(gutter).toBe(6)
  })
})
