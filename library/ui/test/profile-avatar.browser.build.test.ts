// @vitest-environment node
import { beforeAll, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/profile-avatar.tsx')

describe('when swiping over the ready Profile portrait on mobile', () => {
  beforeAll(async () => {
    await browser.session.send('Emulation.setDeviceMetricsOverride', {
      width: 390,
      height: 700,
      deviceScaleFactor: 1,
      mobile: true
    })
    await browser.session.send('Emulation.setTouchEmulationEnabled', {
      enabled: true,
      maxTouchPoints: 1
    })
    await browser.session.navigate(browser.origin)
  })

  it('should scroll the page', async () => {
    const start = await browser.evaluate<{ x: number; y: number; top: number }>(`(async () => {
      const frame = () => new Promise(requestAnimationFrame);
      const selector = '[role="img"][aria-hidden="false"] canvas';
      for (let i = 0; i < 120 && !document.querySelector(selector); i++) await frame();
      const box = document.querySelector(selector).getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2, top: scrollY };
    })()`)
    const point = { x: start.x, y: start.y, id: 1 }
    await browser.session.send('Input.dispatchTouchEvent', {
      type: 'touchStart',
      touchPoints: [point]
    })
    try {
      for (const distance of [25, 50, 75, 100, 125, 150]) {
        await browser.session.send('Input.dispatchTouchEvent', {
          type: 'touchMove',
          touchPoints: [{ ...point, y: point.y - distance }]
        })
      }
    } finally {
      await browser.session.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] })
    }
    const scroll = await browser.evaluate<number>(`(async () => {
      for (let i = 0; i < 50 && scrollY <= ${start.top}; i++) {
        await new Promise(requestAnimationFrame);
      }
      return scrollY;
    })()`)
    expect(scroll).toBeGreaterThan(start.top)
  })
})
