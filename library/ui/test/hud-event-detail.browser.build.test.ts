// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/event-detail.tsx')

type Geometry = {
  dialog: { left: number; right: number }
  cover: { left: number; right: number }
  thumb: { visibility: string; width: number }
}

describe('when the HUD event detail scrolls a description taller than the panel', () => {
  it('should draw the cover from edge to edge of the dialog while its dark thumb shows', async () => {
    await browser.session.navigate(browser.origin)
    const geometry = await browser.evaluate<Geometry>(`(async()=>{
      for (let n = 0; n < 150 && !document.querySelector('[role=dialog] [data-tone=dark][data-scrolls]'); n++) await new Promise((r) => setTimeout(r, 20))
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
      const dialog = document.querySelector('[role=dialog]')
      const cover = dialog.querySelector('img')
      const pill = dialog.querySelector('[data-tone=dark] > span')
      const d = dialog.getBoundingClientRect(), c = cover.getBoundingClientRect()
      return {
        dialog: { left: d.left, right: d.right },
        cover: { left: c.left, right: c.right },
        thumb: { visibility: getComputedStyle(pill).visibility, width: pill.offsetWidth }
      }
    })()`)
    expect(geometry.thumb).toEqual({ visibility: 'visible', width: 16 })
    expect(geometry.cover.left).toBeCloseTo(geometry.dialog.left, 1)
    expect(geometry.cover.right).toBeCloseTo(geometry.dialog.right, 1)
  })

  it('should end the scroll with the Jump In row above the bottom fade', async () => {
    await browser.session.navigate(browser.origin)
    const end = await browser.evaluate<{
      overflows: boolean
      jumpBottom: number
      fadeTop: number
    }>(`(async()=>{
      for (let n = 0; n < 150 && !document.querySelector('[role=dialog] [data-tone=dark][data-scrolls]'); n++) await new Promise((r) => setTimeout(r, 20))
      const fadeOf = (scroller) => {
        const m = /calc\\(100% - (\\d+(?:\\.\\d+)?)px\\), (?:rgba\\(0, 0, 0, 0\\)|transparent) 100%\\)/.exec(getComputedStyle(scroller).maskImage)
        if (!m) throw new Error('no bottom fade: ' + getComputedStyle(scroller).maskImage)
        return Number(m[1]) * (scroller.getBoundingClientRect().height / scroller.offsetHeight)
      }
      const jump = document.querySelector('[role=dialog] [aria-label^="Jump in to "]')
      const scroller = jump.closest('[tabindex="0"]')
      const overflows = scroller.scrollHeight > scroller.clientHeight
      // Late layout (images, fonts) can grow the content after the first jump, so keep it pinned to the end.
      for (let n = 0; n < 10; n++) {
        scroller.scrollTop = scroller.scrollHeight
        await new Promise((r) => requestAnimationFrame(r))
      }
      return { overflows, jumpBottom: jump.getBoundingClientRect().bottom, fadeTop: scroller.getBoundingClientRect().bottom - fadeOf(scroller) }
    })()`)
    expect(end.overflows).toBe(true)
    expect(end.jumpBottom).toBeLessThanOrEqual(end.fadeTop + 1) // offsetHeight rounds to whole pixels
  })
})
