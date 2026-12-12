import { render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { ShopSaleTag } from './ShopSaleTag'

describe('ShopSaleTag', () => {
  describe('when the sale cuts the price by a percentage', () => {
    beforeEach(() => {
      render(<ShopSaleTag pct={70} testId="card-sale-badge" />)
    })

    it('should draw the design system discount badge with the flame and the cut', () => {
      const tag = screen.getByTestId('card-sale-badge')
      expect(tag).toHaveTextContent('🔥-70%')
      expect(tag).toHaveAttribute('data-size', 'sm')
      expect(screen.getByText('🔥')).toHaveAttribute('aria-hidden', 'true')
    })

    it('should keep the class pages place it by', () => {
      expect(screen.getByTestId('card-sale-badge')).toHaveClass('shop-saletag')
    })
  })

  describe('when the cut rounds to nothing', () => {
    beforeEach(() => {
      render(<ShopSaleTag pct={0} testId="tag" />)
    })

    it('should say sale instead of a percentage', () => {
      expect(screen.getByTestId('tag')).toHaveTextContent('🔥SALE')
    })
  })

  describe('when drawn beside an item name', () => {
    beforeEach(() => {
      render(<ShopSaleTag pct={25} size="lg" testId="tag" />)
    })

    it('should take the large size', () => {
      expect(screen.getByTestId('tag')).toHaveAttribute('data-size', 'lg')
    })
  })
})
