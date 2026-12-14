import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { manaWei } from '../../../shop/model/money'
import { ShopCatalogueCreditsAmount, ShopCatalogueManaAmount } from './ShopCataloguePrice'

const mark = (root: HTMLElement) => root.querySelector('.shop-price__mark')!

describe('ShopCatalogueCreditsAmount', () => {
  describe('when it has no size', () => {
    it('should keep the cards\' 15px mark, compact figure and no size', () => {
      const { container } = render(<ShopCatalogueCreditsAmount credits={1250} />)
      const root = container.firstElementChild as HTMLElement
      expect(root).not.toHaveAttribute('data-size')
      expect(mark(root)).toHaveAttribute('width', '15')
      expect(root).toHaveTextContent('1.25K')
    })
  })

  describe.each([
    ['sm', '12'],
    ['md', '16'],
    ['lg', '20']
  ] as const)('when its size is %s', (size, px) => {
    it(`should draw a ${px}px mark, the full-colour coin too`, () => {
      const { container } = render(
        <>
          <ShopCatalogueCreditsAmount credits={97} size={size} />
          <ShopCatalogueCreditsAmount credits={97} size={size} colour />
        </>
      )
      const [plain, coin] = Array.from(container.children) as HTMLElement[]
      expect(plain).toHaveAttribute('data-size', size)
      expect(mark(plain!)).toHaveAttribute('width', px)
      expect(mark(coin!).tagName).toBe('IMG')
      expect(mark(coin!)).toHaveAttribute('width', px)
    })
  })

  describe('when it is full', () => {
    it('should write the exact, grouped figure and still read the amount with its unit', () => {
      const { container } = render(<ShopCatalogueCreditsAmount credits={1250} size="sm" full />)
      const root = container.firstElementChild as HTMLElement
      expect(root.querySelector('[aria-hidden]:not(svg, img)')).toHaveTextContent(/^1,250$/)
      expect(root.querySelector('.shop-sr')).toHaveTextContent(/1,?250 Credits/)
    })
  })
})

describe('ShopCatalogueManaAmount', () => {
  it('should keep its 14px mark without a size and take the preset with one', () => {
    const wei = manaWei(970n * 10n ** 18n)
    const { container } = render(
      <>
        <ShopCatalogueManaAmount wei={wei} network="ethereum" />
        <ShopCatalogueManaAmount wei={wei} network="ethereum" size="lg" />
      </>
    )
    const [plain, sized] = Array.from(container.children) as HTMLElement[]
    expect(plain).not.toHaveAttribute('data-size')
    expect(mark(plain!)).toHaveAttribute('width', '14')
    expect(sized).toHaveAttribute('data-size', 'lg')
    expect(mark(sized!)).toHaveAttribute('width', '20')
    expect(sized).toHaveTextContent('970')
  })

  it("should draw its mark at markSize beside a figure of another size, as Figma's table-cell price does", () => {
    const wei = manaWei(12n * 10n ** 18n)
    const { container } = render(
      <>
        <ShopCatalogueManaAmount wei={wei} size="sm" markSize="lg" />
        <ShopCatalogueManaAmount wei={wei} markSize="md" />
      </>
    )
    const [cell, bare] = Array.from(container.children) as HTMLElement[]
    expect(cell).toHaveAttribute('data-size', 'sm')
    expect(mark(cell!)).toHaveAttribute('width', '20')
    expect(bare).not.toHaveAttribute('data-size')
    expect(mark(bare!)).toHaveAttribute('width', '16')
  })
})
