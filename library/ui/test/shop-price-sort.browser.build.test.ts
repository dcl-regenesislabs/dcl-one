// @vitest-environment node
import { expect, it } from 'vitest'
import { waitForFixture } from './fixture-state.helpers'
import { productionBrowser } from './production-browser.helpers'

const browser = productionBrowser('test/consumer/shop-price-sort.tsx')

it.each([320, 390, 1440])('shows the complete selected price sort at %i px', async (width) => {
  await browser.session.send('Emulation.setDeviceMetricsOverride', {
    width,
    height: 844,
    deviceScaleFactor: 1,
    mobile: false
  })
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'Shop price sorts',
    () => browser.evaluate('document.querySelectorAll("[role=combobox]").length'),
    (count) => count === 2,
    () => browser.evaluate('new Promise(resolve => requestAnimationFrame(resolve))'),
    () => browser.session.runtimeErrors
  )
  const controls = await browser.evaluate<{ text: string; fits: boolean }[]>(
    `(async () => {
      await document.fonts.ready
      return Array.from(document.querySelectorAll('[role=combobox]'), (button) => {
        const value = button.querySelector(':scope > span:not([aria-hidden])')
        const bounds = button.getBoundingClientRect()
        return { text: value.textContent, fits: value.scrollWidth <= value.clientWidth && bounds.right <= innerWidth }
      })
    })()`
  )
  const searchFits = await browser.evaluate<boolean>(
    `(() => {
      const box = document.querySelector('[role="searchbox"]').getBoundingClientRect()
      return box.width > 0 && box.left >= 0 && box.right <= innerWidth && document.documentElement.scrollWidth <= innerWidth
    })()`
  )
  expect(searchFits).toBe(true)
  expect(controls).toEqual([
    { text: 'Cheapest', fits: true },
    { text: 'Most Expensive', fits: true }
  ])
})
