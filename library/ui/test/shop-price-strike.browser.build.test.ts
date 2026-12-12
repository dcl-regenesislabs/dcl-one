// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'
import type { AmountStyle } from './consumer/shop-price-strike-browser'

const browser = productionBrowser('test/consumer/shop-price-strike-browser.tsx')

let errorStart = 0
const errors = () => browser.session.runtimeErrors.slice(errorStart)
const nextFrame = () =>
  browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))')
const style = (id: string) =>
  browser.evaluate<AmountStyle>(`window.shopPriceProbe.amountStyle(${JSON.stringify(id)})`)

beforeEach(async () => {
  errorStart = browser.session.runtimeErrors.length
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'ShopCataloguePrice strike fixture',
    () =>
      browser.evaluate<boolean>(
        `Boolean(document.querySelector('[data-testid="now-lg"]')&&document.fonts.status==='loaded')`
      ),
    Boolean,
    nextFrame,
    errors
  )
})
afterEach(() => {
  expect(errors()).toEqual([])
})

describe('when a struck Credits price is given a size', () => {
  it('should keep the struck look of a price without one, in every size', async () => {
    const was = await style('was')
    expect(was.decoration).toBe('line-through')
    for (const size of ['sm', 'md', 'lg']) expect(await style(`was-${size}`)).toEqual(was)
  })

  it('should still size a price that is not struck', async () => {
    const was = await style('was')
    const sizes = await Promise.all(['sm', 'md', 'lg'].map((size) => style(`now-${size}`)))
    expect(new Set(sizes.map((s) => s.fontSize)).size).toBe(3)
    for (const now of sizes) {
      expect(now.decoration).toBe('none')
      expect(now.color).not.toBe(was.color)
    }
  })
})
