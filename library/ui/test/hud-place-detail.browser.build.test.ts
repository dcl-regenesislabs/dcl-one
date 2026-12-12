// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('apps/hud/test/browser/place-detail.tsx')

describe('when the HUD place detail scrolls a description taller than its body', () => {
  it('should end the scroll with the last row above the bottom fade', async () => {
    await browser.session.navigate(browser.origin)
    const end = await browser.evaluate<{
      overflows: boolean
      lastBottom: number
      fadeTop: number
    }>(`(async()=>{
      for (let n = 0; n < 150 && !document.querySelector('[role=dialog] [data-tone=dark][data-scrolls]'); n++) await new Promise((r) => setTimeout(r, 20))
      const fadeOf = (scroller) => {
        const m = /calc\\(100% - (\\d+(?:\\.\\d+)?)px\\), (?:rgba\\(0, 0, 0, 0\\)|transparent) 100%\\)/.exec(getComputedStyle(scroller).maskImage)
        if (!m) throw new Error('no bottom fade: ' + getComputedStyle(scroller).maskImage)
        return Number(m[1]) * (scroller.getBoundingClientRect().height / scroller.offsetHeight)
      }
      const updated = [...document.querySelectorAll('[role=dialog] h3')].find((h) => h.textContent === 'UPDATED').parentElement
      const scroller = updated.closest('[tabindex="0"]')
      const overflows = scroller.scrollHeight > scroller.clientHeight
      // Late layout (images, fonts) can grow the content after the first jump, so keep it pinned to the end.
      for (let n = 0; n < 10; n++) {
        scroller.scrollTop = scroller.scrollHeight
        await new Promise((r) => requestAnimationFrame(r))
      }
      return { overflows, lastBottom: updated.getBoundingClientRect().bottom, fadeTop: scroller.getBoundingClientRect().bottom - fadeOf(scroller) }
    })()`)
    expect(end.overflows).toBe(true)
    expect(end.lastBottom).toBeLessThanOrEqual(end.fadeTop + 1) // offsetHeight rounds to whole pixels
  })
})
