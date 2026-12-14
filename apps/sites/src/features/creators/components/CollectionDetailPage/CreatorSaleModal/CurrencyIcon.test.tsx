// @vitest-environment jsdom
import '@/data/lib/creators/test/setup'
import { cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it } from 'vitest'
import { CurrencyTips } from '@dcl/one-ui'
import { CurrencyIcon } from './CurrencyIcon'

afterEach(cleanup)

async function hovered(icon: Element) {
  await userEvent.hover(icon)
  return screen.queryAllByRole('tooltip').map((tip) => tip.textContent)
}

describe('when a sale draws its currency icon under the Sites currency tips', () => {
  it('should name the Credits and Polygon MANA icons on hover', async () => {
    const { container } = render(
      <CurrencyTips chains={{ polygon: 137 }}>
        <CurrencyIcon />
        <CurrencyIcon currency="mana" />
      </CurrencyTips>
    )
    const [credits, mana] = container.querySelectorAll('[data-sale-icon]')
    expect(await hovered(credits!)).toEqual(['Credits'])
    await userEvent.unhover(credits!)
    expect(await hovered(mana!)).toEqual(['MANA on Polygon'])
  })

  it('should keep an illustration plain', async () => {
    const { container } = render(
      <CurrencyTips>
        <CurrencyIcon size={48} tip={false} />
      </CurrencyTips>
    )
    expect(await hovered(container.querySelector('[data-sale-icon]')!)).toEqual([])
  })
})
