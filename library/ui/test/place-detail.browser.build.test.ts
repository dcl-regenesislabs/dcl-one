// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/place-detail-browser.tsx')

describe('when a populated place opens on desktop', () => {
  it('should keep the scene viewer visible beside chat inside the scrolling detail', async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 1440,
      height: 900,
      deviceScaleFactor: 1,
      mobile: false
    })
    await browser.session.navigate(browser.origin)
    await browser.session.send('Page.bringToFront')
    await expect
      .poll(() =>
        browser.evaluate(
          "Boolean(document.querySelector('dialog[open] section[aria-label] button'))"
        )
      )
      .toBe(true)
    const layout = await browser.evaluate<{
      height: number
      beside: boolean
      reachable: boolean
    }>(`(async () => {
      const viewer = document.querySelector('dialog section[aria-label="Genesis Plaza"]')
      const button = viewer.querySelector('button')
      button.scrollIntoView({ block: 'center' })
      await new Promise(resolve => requestAnimationFrame(resolve))
      const scene = viewer.getBoundingClientRect()
      const chat = [...document.querySelectorAll('dialog h2')].find(h => h.textContent === 'In-World Chat').getBoundingClientRect()
      const box = button.getBoundingClientRect()
      return {
        height: scene.height,
        beside: scene.right <= chat.left && chat.top < scene.bottom,
        reachable: button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
      }
    })()`)
    expect(layout.height).toBeGreaterThan(0)
    expect(layout.beside).toBe(true)
    expect(layout.reachable).toBe(true)
  })
})
