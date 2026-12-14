import { fireEvent, render, screen, within } from '@testing-library/react'
import type { ComponentProps } from 'react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import { CurrencyTips } from '../../components/CurrencyTip/CurrencyTip'
import type { ShopCardLinkProps } from '../../components/ShopCard/ShopCard'
import type { ManaWei } from '../../../shop/model/money'
import {
  ShopActivityListings,
  ShopActivityOffers,
  ShopActivityOwners,
  ShopItemActivity,
  ShopLatestSales,
  type ShopActivityListingRow
} from './ShopItemActivity'

const SELLER = '0x00000000000000000000000000000000000a11ce'
const BUYER = '0x0000000000000000000000000000000000000b0b'
const profiles = { [SELLER]: { name: 'MAMATRAX' }, [BUYER]: { name: 'Bob' } }

const Link = ({ href, ...props }: ShopCardLinkProps) => <a href={href} {...props} />
const routing = { Link, accountHref: (address: string) => `/shop/accounts/${address}`, profiles }
const paging = { page: 0, onPage: () => undefined }
const mana = (n: number) => (BigInt(n) * 10n ** 18n) as ManaWei

const listing = (over: Partial<ShopActivityListingRow> = {}): ShopActivityListingRow => ({
  key: 't-1',
  tokenId: '101',
  seller: SELLER,
  issuedId: '7',
  mana: mana(15),
  expires: 'in 3 days',
  href: '/shop/token/0xc0/101',
  own: false,
  ...over
})

function listings(props: Partial<ComponentProps<typeof ShopActivityListings>> = {}) {
  return render(
    <ShopActivityListings
      rows={[listing()]}
      loaded
      sort="cheapest"
      onSort={() => undefined}
      total={1}
      network="polygon"
      {...paging}
      {...routing}
      {...props}
    />
  )
}

describe('ShopActivityListings', () => {
  it("should draw a listing's seller as a link to the account, its issue, price and expiry", () => {
    listings()
    const row = screen.getByTestId('activity-listing')
    expect(within(row).getByRole('link', { name: 'MAMATRAX' })).toHaveAttribute(
      'href',
      `/shop/accounts/${SELLER}`
    )
    expect(row).toHaveTextContent('# 7')
    expect(row).toHaveTextContent('in 3 days')
    expect(row).toHaveTextContent('15')
  })

  it("should follow BUY through the caller's router on a plain click, and leave a modified click to the browser", () => {
    const onNavigate = vi.fn()
    listings({ onNavigate })
    const buy = screen.getByTestId('activity-buy')
    expect(buy).toHaveAttribute('href', '/shop/token/0xc0/101')
    fireEvent.click(buy, { ctrlKey: true })
    expect(onNavigate).not.toHaveBeenCalled()
    expect(fireEvent.click(buy)).toBe(false)
    expect(onNavigate).toHaveBeenCalledWith('/shop/token/0xc0/101')
  })

  it("should link the visitor's own listing to its copy instead of offering to buy it", () => {
    listings({ rows: [listing({ own: true })] })
    expect(screen.queryByTestId('activity-buy')).toBeNull()
    expect(screen.getByRole('link', { name: 'Your listing, # 7' })).toHaveAttribute(
      'href',
      '/shop/token/0xc0/101'
    )
  })

  it('should say "MANA" for a listing without a figure, priced when it is bought', () => {
    listings({ rows: [listing({ mana: null })] })
    const priced = screen.getByTestId('activity-listing').querySelectorAll('[data-kind="mana-at-checkout"]')
    expect(priced.length).toBeGreaterThan(0)
    expect(priced[0]).toHaveTextContent('MANA')
  })

  it("should put a figureless price's note on its text under the currency tips, and on the whole price without them", async () => {
    const note = 'Priced in MANA at checkout'
    const priced = () =>
      screen.getByTestId('activity-listing').querySelector('[data-kind="mana-at-checkout"]')!
    const { unmount } = listings({ rows: [listing({ mana: null })] })
    expect(priced()).toHaveAttribute('title', note)
    expect(within(priced() as HTMLElement).getByText('MANA')).not.toHaveAttribute('title')
    unmount()
    render(
      <CurrencyTips>
        <ShopActivityListings
          rows={[listing({ mana: null })]}
          loaded
          sort="cheapest"
          onSort={() => undefined}
          total={1}
          network="polygon"
          {...paging}
          {...routing}
        />
      </CurrencyTips>
    )
    const mark = priced().querySelector('svg')!
    for (let node: Element | null = mark; node; node = node.parentElement)
      expect(node.hasAttribute('title'), node.tagName).toBe(false)
    expect(within(priced() as HTMLElement).getByText('MANA')).toHaveAttribute('title', note)
    await userEvent.hover(mark)
    expect(screen.getAllByRole('tooltip').map((tip) => tip.textContent)).toEqual(['MANA on Polygon'])
  })

  it('should page only past five listings and say which ones show', () => {
    listings({ total: 5 })
    expect(screen.getByText('Showing 1-5 of 5')).toBeInTheDocument()
    expect(screen.queryByRole('navigation')).toBeNull()
  })

  it('should say no copies are on sale when there is no listing', () => {
    listings({ rows: [], total: 0 })
    expect(screen.getByText('No copies are on sale right now.')).toBeInTheDocument()
    expect(screen.queryByTestId('activity-listing')).toBeNull()
  })

  it('should not say no copies are on sale while its reads have not answered', () => {
    listings({ rows: [], total: 0, loaded: false })
    expect(screen.queryByText('No copies are on sale right now.')).toBeNull()
  })

  it('should keep the rows that answered and say some may be missing when another read failed', () => {
    const onRetry = vi.fn()
    listings({ failed: { onRetry } })
    expect(screen.getByTestId('activity-listing')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('Some listings could not be loaded.')
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it('should draw placeholder rows and no summary while its reads have not answered, never "Showing 0-0 of 0"', () => {
    listings({ rows: [], total: 0, loaded: false })
    expect(screen.getAllByTestId('activity-placeholder')).toHaveLength(5)
    expect(screen.queryByText(/Showing/)).toBeNull()
    expect(screen.getByRole('table', { name: 'Listings' })).toHaveAttribute('aria-busy', 'true')
  })

  it('should read as a table: the column titles, and each value as a cell of its row', () => {
    listings()
    const table = screen.getByRole('table', { name: 'Listings' })
    expect(within(table).getAllByRole('columnheader').map((h) => h.textContent)).toEqual([
      'Seller',
      'Issue number',
      'Price',
      'Expires'
    ])
    const row = within(table).getAllByRole('row')[1]
    expect(within(row).getAllByRole('cell')[1]).toHaveTextContent('# 7')
    expect(table).not.toHaveAttribute('aria-busy')
  })

  it("should put the caller's notice over the table, not inside it", () => {
    listings({ failed: { onRetry: () => undefined, message: 'Some issue numbers could not be loaded.' } })
    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent('Some issue numbers could not be loaded.')
    expect(alert.closest('[role="table"]')).toBeNull()
  })

  it('should say a failed read failed, with a retry, instead of saying no copies are on sale', () => {
    const onRetry = vi.fn()
    listings({ rows: [], total: 0, loaded: false, failed: { onRetry } })
    expect(screen.getByRole('alert')).toHaveTextContent('This page could not be loaded.')
    expect(screen.queryByText('No copies are on sale right now.')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })
})

describe('ShopActivityOwners', () => {
  const owners = (props: Partial<ComponentProps<typeof ShopActivityOwners>>) =>
    render(
      <ShopActivityOwners
        rows={[]}
        loaded
        sort="issueNumber"
        onSort={() => undefined}
        total={0}
        {...paging}
        {...routing}
        {...props}
      />
    )

  it('should say no one owns the item only once the owners answered', () => {
    const view = owners({ loaded: false })
    expect(screen.queryByText('No one owns this item yet.')).toBeNull()
    view.unmount()
    owners({ loaded: true })
    expect(screen.getByText('No one owns this item yet.')).toBeInTheDocument()
  })

  it("should say a page failed over the rows kept from the last one, with a retry", () => {
    const onRetry = vi.fn()
    owners({ rows: [{ key: '1000', owner: SELLER, issuedId: '3', href: '/shop/token/0xc0/1000' }], total: 7, failed: { onRetry } })
    expect(screen.getByTestId('activity-owner')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('This page could not be loaded.')
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it('should say a failed read failed, with a retry, instead of an empty table', () => {
    const onRetry = vi.fn()
    owners({ loaded: false, failed: { onRetry } })
    expect(screen.getByRole('alert')).toHaveTextContent('This page could not be loaded.')
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })

  it('should draw placeholder rows while the owners have not answered, and read as a table once they have', () => {
    const view = owners({ loaded: false })
    expect(screen.getAllByTestId('activity-placeholder')).toHaveLength(5)
    view.unmount()
    owners({ rows: [{ key: '1000', owner: SELLER, issuedId: '3', href: '/shop/token/0xc0/1000' }], total: 1 })
    const table = screen.getByRole('table', { name: 'Owners' })
    expect(within(table).getAllByRole('columnheader').map((h) => h.textContent)).toEqual(['Owner', 'Issue number'])
    expect(within(within(table).getAllByRole('row')[1]).getAllByRole('cell')[1]).toHaveTextContent('# 3')
  })

  it("should link each copy from its owner's row", () => {
    owners({ rows: [{ key: '1000', owner: SELLER, issuedId: '3', href: '/shop/token/0xc0/1000' }], total: 1 })
    const row = screen.getByTestId('activity-owner')
    expect(within(row).getByRole('link', { name: 'View copy # 3' })).toHaveAttribute(
      'href',
      '/shop/token/0xc0/1000'
    )
  })
})

describe('ShopActivityOffers', () => {
  it('should offer to make one when there is none open', () => {
    render(
      <ShopActivityOffers
        rows={[]}
        loaded
        sort="highest"
        onSort={() => undefined}
        total={0}
        network="polygon"
        bidHref="/shop/item/0xc0/1/bid"
        {...paging}
        {...routing}
      />
    )
    expect(screen.getByText('There are no offers yet')).toBeInTheDocument()
    expect(screen.getByTestId('activity-make-offer')).toHaveAttribute('href', '/shop/item/0xc0/1/bid')
  })

  it('should draw placeholder rows under the column titles while the offers have not answered', () => {
    render(
      <ShopActivityOffers
        rows={[]}
        loaded={false}
        sort="highest"
        onSort={() => undefined}
        total={0}
        network="polygon"
        bidHref="/shop/item/0xc0/1/bid"
        {...paging}
        {...routing}
      />
    )
    const table = screen.getByRole('table', { name: 'Offers' })
    expect(within(table).getAllByRole('columnheader').map((h) => h.textContent)).toEqual(['Bidder', 'Price', 'Expires'])
    expect(screen.getAllByTestId('activity-placeholder')).toHaveLength(5)
    expect(screen.queryByText('There are no offers yet')).toBeNull()
    expect(screen.queryByText(/Showing/)).toBeNull()
  })

  it('should say a refresh failed over the offers it already shows, with a retry', () => {
    const onRetry = vi.fn()
    render(
      <ShopActivityOffers
        rows={[{ key: 'b1', bidder: SELLER, mana: mana(2), expires: 'in 3 days' }]}
        loaded
        failed={{ onRetry }}
        sort="highest"
        onSort={() => undefined}
        total={1}
        network="polygon"
        bidHref="/shop/item/0xc0/1/bid"
        {...paging}
        {...routing}
      />
    )
    expect(screen.getByTestId('activity-offer')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('This page could not be loaded.')
  })

  it('should say a failed read failed, with a retry, instead of the empty state', () => {
    const onRetry = vi.fn()
    render(
      <ShopActivityOffers
        rows={[]}
        loaded={false}
        failed={{ onRetry }}
        sort="highest"
        onSort={() => undefined}
        total={0}
        network="polygon"
        bidHref="/shop/item/0xc0/1/bid"
        {...paging}
        {...routing}
      />
    )
    expect(screen.getByRole('alert')).toHaveTextContent('This page could not be loaded.')
    expect(screen.queryByText('There are no offers yet')).toBeNull()
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
  })
})

describe('ShopLatestSales', () => {
  const sale = {
    key: 's-1',
    seller: SELLER,
    buyer: BUYER,
    type: 'Mint',
    when: '1 day ago',
    mana: mana(2),
    network: 'ethereum' as const
  }

  it('should draw each sale with both accounts, its type, time and price under the title', () => {
    render(<ShopLatestSales rows={[sale]} total={1} failed={null} {...paging} {...routing} />)
    expect(screen.getByRole('region', { name: 'Latest Sales' })).toBeInTheDocument()
    const row = screen.getByTestId('sale-row')
    expect(within(row).getAllByRole('link', { name: 'MAMATRAX' }).length).toBeGreaterThan(0)
    expect(within(row).getAllByRole('link', { name: 'Bob' }).length).toBeGreaterThan(0)
    expect(row).toHaveTextContent('Mint · 1 day ago')
    expect(screen.getByText('Showing 1-1 of 1')).toBeInTheDocument()
  })

  it('should read as a table: the five columns as headers, each sale a row of cells', () => {
    render(<ShopLatestSales rows={[sale]} total={1} failed={null} {...paging} {...routing} />)
    const table = screen.getByRole('table', { name: 'Latest Sales' })
    expect(within(table).getAllByRole('columnheader').map((h) => h.textContent)).toEqual([
      'From',
      'To',
      'Type',
      'When',
      'Price'
    ])
    expect(within(table).getAllByRole('row')).toHaveLength(2)
    expect(within(screen.getByTestId('sale-row')).getAllByRole('cell').length).toBeGreaterThanOrEqual(5)
  })

  it('should say a later page failed, with a retry, instead of an empty table', () => {
    const onRetry = vi.fn()
    render(<ShopLatestSales rows={[]} page={1} total={6} onPage={() => undefined} failed={{ onRetry }} {...routing} />)
    const alert = screen.getByTestId('history-error')
    expect(alert).toHaveTextContent('This page could not be loaded.')
    fireEvent.click(within(alert).getByRole('button', { name: 'Try again' }))
    expect(onRetry).toHaveBeenCalledOnce()
  })
})

describe('ShopItemActivity', () => {
  it('should draw only the tabs it is given', () => {
    render(
      <ShopItemActivity tab="owners" onTab={() => undefined} tabs={['owners']}>
        <p>owners</p>
      </ShopItemActivity>
    )
    expect(screen.getAllByRole('tab').map((t) => t.textContent)).toEqual(['Owners'])
  })


  it('should give each block its own tab and panel ids, so two blocks never point at each other', () => {
    render(
      <>
        <ShopItemActivity id="first" tab="listings" onTab={() => undefined}>
          <p>one</p>
        </ShopItemActivity>
        <ShopItemActivity tab="owners" onTab={() => undefined}>
          <p>two</p>
        </ShopItemActivity>
      </>
    )
    const panels = screen.getAllByRole('tabpanel')
    expect(new Set(panels.map((p) => p.id)).size).toBe(2)
    for (const panel of panels) {
      const tab = document.getElementById(panel.getAttribute('aria-labelledby')!)!
      expect(tab.getAttribute('aria-controls')).toBe(panel.id)
      expect(panel.closest('section')!.contains(tab)).toBe(true)
    }
    expect(screen.getAllByTestId('item-activity')[0]).toHaveAttribute('id', 'first')
  })
})
