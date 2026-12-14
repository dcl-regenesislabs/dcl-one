// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'
import type { Corners } from './consumer/shop-card-corners-browser'

const browser = productionBrowser('test/consumer/shop-card-corners-browser.tsx')

let errorStart = 0
const errors = () => browser.session.runtimeErrors.slice(errorStart)
const nextFrame = () =>
  browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))')
const settle = () => browser.evaluate('new Promise(resolve=>setTimeout(resolve,300))')
const corners = (id: string) =>
  browser.evaluate<Corners>(`window.shopCardProbe.corners(${JSON.stringify(id)})`)

beforeEach(async () => {
  errorStart = browser.session.runtimeErrors.length
  await browser.session.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 0, y: 0 })
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'ShopCard corners fixture',
    () =>
      browser.evaluate<boolean>(
        `Boolean(document.getElementById('no-count')&&document.fonts.status==='loaded')`
      ),
    Boolean,
    nextFrame,
    errors
  )
})
afterEach(() => {
  expect(errors()).toEqual([])
})

describe('when a Shop card shows a favorite and a discount', () => {
  it.each(['with-discount', 'with-sale-tag', 'no-count'])(
    'should keep both 6px inside the thumbnail corners on the %s card',
    async (id) => {
      const { favorite, discount } = await corners(id)
      expect(favorite).toEqual({ top: 6, right: 6 })
      expect(discount).toEqual({ bottom: 6, left: 6 })
    }
  )

  it.each(['with-discount', 'with-sale-tag', 'no-count'])(
    'should draw the discount as the design system badge, 18px high with 6px corners, on the %s card',
    async (id) => {
      expect((await corners(id)).badge).toEqual({ height: 18, radius: '6px' })
    }
  )

  it('should draw the favorite counter as a white 24px pill with the count in 12px semibold black', async () => {
    const { pill, count } = await corners('with-discount')
    expect(pill).toEqual({
      height: 24,
      radius: '9999px',
      padding: '0px 6px',
      gap: '4px',
      background: 'rgb(255, 255, 255)'
    })
    expect(count).toEqual({ fontSize: '12px', fontWeight: '600', color: 'rgb(0, 0, 0)' })
  })

  it('should draw a saved heart all in ruby, its outline too, and an unsaved one in black', async () => {
    expect((await corners('with-sale-tag')).heart).toBe('rgb(255, 45, 85)')
    expect((await corners('with-discount')).heart).toBe('rgb(0, 0, 0)')
  })

  it.each(['with-discount', 'with-sale-tag', 'no-count'])(
    'should take a press in the corner gap beside or under the pill on the %s card, and none past it',
    async (id) => {
      expect((await corners(id)).reach).toEqual({ left: true, below: true, beyond: false })
    }
  )

  it('should keep a favorite nobody saved yet a 24px circle around its heart', async () => {
    const { pill } = await corners('no-count')
    expect(pill).toMatchObject({ height: 24, radius: '9999px', padding: '0px' })
  })

  describe('and the pointer rests on the favorite', () => {
    it('should turn the pill pearl', async () => {
      const rest = await corners('with-discount')
      await browser.session.send('Input.dispatchMouseEvent', {
        type: 'mouseMoved',
        x: rest.favoriteX,
        y: rest.favoriteY
      })
      await settle()
      const hovered = await corners('with-discount')
      expect(hovered.pill.background).toBe('rgb(236, 235, 237)')
      expect(hovered.favorite).toEqual(rest.favorite)
    })
  })
})
