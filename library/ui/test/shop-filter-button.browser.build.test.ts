// @vitest-environment node
import { describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'

const browser = productionBrowser('test/consumer/shop-filter-button.tsx')

describe('Shop filter button', () => {
  it('centers the filter icon and opens filters on narrow screens', async () => {
    await browser.session.navigate(browser.origin)
    await waitForFixture(
      'filter button',
      () => browser.evaluate("Boolean(document.querySelector('[data-testid=open-filters]'))"),
      Boolean,
      () => browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))'),
      () => browser.session.runtimeErrors
    )
    for (const width of [320, 390]) {
      await browser.session.send('Emulation.setDeviceMetricsOverride', {
        width,
        height: 844,
        deviceScaleFactor: 1,
        mobile: false
      })
      const geometry = await browser.evaluate<{ offset: number; name: string }>(`(() => {
        const button = document.querySelector('[data-testid=open-filters]')
        const icon = button.querySelector('svg')
        const b = button.getBoundingClientRect(), i = icon.getBoundingClientRect()
        return { offset: Math.abs((b.top + b.bottom - i.top - i.bottom) / 2), name: button.textContent.trim() }
      })()`)
      expect(geometry.offset).toBeLessThan(0.5)
      expect(geometry.name).toBe('Filters')
    }
    await browser.evaluate("document.querySelector('[data-testid=open-filters]').click()")
    expect(await browser.evaluate("document.body.getAttribute('data-opened')")).toBe('true')
  })
})
