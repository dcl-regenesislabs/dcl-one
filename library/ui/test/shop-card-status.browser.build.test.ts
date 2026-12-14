// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { productionBrowser } from './production-browser.helpers'
import { waitForFixture } from './fixture-state.helpers'
import type { StatusLayout } from './consumer/shop-card-status-browser'

// The in-world Shop's 187px card with a status in the price's place (ShopCard priceStatus), beside each width of tag.
const browser = productionBrowser('test/consumer/shop-card-status-browser.tsx')

const RARITIES = ['common', 'uncommon', 'legendary', 'mythic'] as const
const STATUSES = ['Not for sale', 'Sold out', 'Price unavailable'] as const
const statusId = (rarity: string, status: string) =>
  `${rarity}-${status.replace(/ /g, '-').toLowerCase()}`
const CASES = STATUSES.flatMap((status) => RARITIES.map((rarity) => [rarity, status] as const))
/** The card's info inset (space/16) and the meta row's gap (space/8). */
const INSET = 16
const GAP = 8

let errorStart = 0
const errors = () => browser.session.runtimeErrors.slice(errorStart)
const nextFrame = () =>
  browser.evaluate('new Promise(resolve=>requestAnimationFrame(()=>resolve(null)))')
const layout = (id: string) =>
  browser.evaluate<StatusLayout>(`window.shopCardStatusProbe.layout(${JSON.stringify(id)})`)
const height = (id: string) =>
  browser.evaluate<number>(`window.shopCardStatusProbe.height(${JSON.stringify(id)})`)

beforeEach(async () => {
  errorStart = browser.session.runtimeErrors.length
  await browser.session.navigate(browser.origin)
  await waitForFixture(
    'ShopCard status fixture',
    () =>
      browser.evaluate<boolean>(
        `Boolean(document.querySelector('[data-testid="mythic-price-unavailable"]')&&document.fonts.status==='loaded')`
      ),
    Boolean,
    nextFrame,
    errors
  )
})
afterEach(() => {
  expect(errors()).toEqual([])
})

describe('when a 187px Shop card shows a status in the price’s place', () => {
  it.each(CASES)(
    'should keep the status beside %s clear of the tag and inside the card (%s)',
    async (rarity, status) => {
      const { card, tag, lines } = await layout(statusId(rarity, status))
      expect(lines.length).toBeGreaterThan(0)
      for (const line of lines) {
        expect(line.left).toBeGreaterThanOrEqual(card.left + INSET - 0.5)
        expect(line.right).toBeLessThanOrEqual(card.right - INSET + 0.5)
        // On the tag's row a line starts after the tag and its gap; otherwise it sits under the tag.
        const beside = line.top < tag.bottom - 0.5
        if (beside) expect(line.left).toBeGreaterThanOrEqual(tag.right + GAP - 0.5)
        else expect(line.top).toBeGreaterThanOrEqual(tag.bottom)
      }
    }
  )

  it.each([['common'], ['mythic']])(
    'should keep Not for sale on one line beside %s',
    async (rarity) => {
      const { tag, lines } = await layout(statusId(rarity, 'Not for sale'))
      expect(lines).toHaveLength(1)
      const [line] = lines as [StatusLayout['lines'][number]]
      expect(line.top).toBeGreaterThanOrEqual(tag.top - 0.5)
      expect(line.bottom).toBeLessThanOrEqual(tag.bottom + 0.5)
    }
  )

  it.each([['uncommon'], ['legendary']])(
    'should fold Not for sale into two lines on the tag’s row beside %s, centred on it',
    async (rarity) => {
      const { tag, lines } = await layout(statusId(rarity, 'Not for sale'))
      expect(lines).toHaveLength(2)
      const [first, second] = lines as [
        StatusLayout['lines'][number],
        StatusLayout['lines'][number]
      ]
      // two 13.2px lines about the tag's middle, a few pixels past its edges (the card's height is checked below)
      const middle = (tag.top + tag.bottom) / 2
      expect(Math.abs((first.top + second.bottom) / 2 - middle)).toBeLessThan(1.5)
      expect(first.top).toBeGreaterThan(tag.top - 4)
      expect(second.bottom).toBeLessThan(tag.bottom + 4)
    }
  )

  it.each(RARITIES.map((r) => [r]))(
    'should keep the card as tall as a priced one when Not for sale stays beside %s',
    async (rarity) => {
      expect(await height(statusId(rarity, 'Not for sale'))).toBe(await height('amount'))
    }
  )

  it('should take Price unavailable to its own line under LEGENDARY, where “unavailable” cannot fit beside it', async () => {
    const { tag, lines } = await layout(statusId('legendary', 'Price unavailable'))
    expect(lines.length).toBeGreaterThan(0)
    for (const line of lines) expect(line.top).toBeGreaterThanOrEqual(tag.bottom)
  })
})
