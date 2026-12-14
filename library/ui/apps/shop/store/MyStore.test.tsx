import { StrictMode } from 'react'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import type { StoreCollection, StoreItem, StoreStats } from '../../../../shop/market/storeStats'
import type { SaleRow } from '../../../../shop/market/sales'
import { resolveRange } from '../../../../shop/market/storeRange'
import { StoreCollectionsPanel, StoreSparkline } from './StoreCollections'
import { StoreDiscountsPanel, StoreEndConfirm, type StoreDiscountRow } from './StoreDiscounts'
import { StoreCurrencyContext, StoreDelta } from './StoreFigures'
import { StoreCurrencySwitch, StoreTabsBar } from './StoreHeader'
import { StoreRecentSales } from './StoreOverview'
import { StoreSalesPanel } from './StoreSalesPanel'
import { tRich } from './format'
import { CurrencyTips } from '../../../components/CurrencyTip/CurrencyTip'

const MANA = 10n ** 18n

function item(n: number, over: Partial<StoreItem> = {}): StoreItem {
  return {
    key: `0xc${n}-${n}`,
    itemId: String(n),
    name: `Item ${n}`,
    thumbnail: '',
    rarity: 'epic',
    left: 10,
    minted: 5,
    sold: n,
    earnedWei: BigInt(n) * MANA,
    lifetimeSold: 5,
    priceCredits: 20,
    manaWei: null,
    createdAt: null,
    state: 'discounted',
    ...over
  }
}

function collection(n: number, over: Partial<StoreCollection> = {}): StoreCollection {
  return {
    contractAddress: `0x${String(n).padStart(40, '0')}`,
    collectionId: `c${n}`,
    name: `Collection ${n}`,
    items: [item(n)],
    listed: 1,
    classic: 0,
    soldOut: 0,
    sold: n,
    earningsWei: BigInt(n) * MANA,
    earningsUsd: null,
    createdAt: null,
    trend: [0, 1, 2],
    claimed: 5,
    runTotal: 15,
    exhausted: false,
    ...over
  }
}

function stats(collections: StoreCollection[]): StoreStats {
  return {
    collections,
    sold: 3,
    mints: 3,
    resales: 0,
    earningsWei: 3n * MANA,
    earningsUsd: null,
    unpricedSales: 0,
    partial: false,
    breakdownPartial: false,
    fetched: 3,
    unattributed: 0,
    unknownCollections: 0,
    royalties: null,
    trendDays: 30,
    listed: 1,
    neverListed: 0,
    classic: 0,
    soldOut: 0
  }
}

const hrefs = {
  collection: (c: StoreCollection) => `/shop/collection/${c.contractAddress}`,
  item: (c: StoreCollection, i: StoreItem) => `/shop/item/${c.contractAddress}/${i.itemId}`,
  manage: (c: StoreCollection) => `/create/collections/${c.collectionId}`
}

describe('StoreDelta', () => {
  describe('when a figure went up', () => {
    it('should say by how much and against what', () => {
      render(<StoreDelta delta={{ current: 12, previous: 10, pct: 20 }} period="30d" />)
      expect(screen.getByTestId('store-delta')).toHaveAttribute('data-dir', 'up')
      expect(screen.getByTestId('store-delta')).toHaveTextContent('20%')
    })
  })

  describe('when the jump is past a thousand percent', () => {
    it('should read as a multiple', () => {
      render(<StoreDelta delta={{ current: 250, previous: 10, pct: 2400 }} period="7d" />)
      expect(screen.getByTestId('store-delta')).toHaveTextContent('25')
      expect(screen.getByTestId('store-delta')).not.toHaveTextContent('2400%')
    })
  })

  describe('when nothing sold in either window', () => {
    it('should draw nothing', () => {
      const { container } = render(<StoreDelta delta={{ current: 0, previous: 0, pct: null }} period="30d" />)
      expect(container).toBeEmptyDOMElement()
    })
  })
})

describe('StoreSparkline', () => {
  describe('when the series is all zeroes', () => {
    it('should draw the baseline and say there were no sales', () => {
      render(<StoreSparkline series={[0, 0, 0]} />)
      expect(screen.getByRole('img')).toHaveAccessibleName(/no sales/i)
    })
  })
})

describe('tRich', () => {
  describe('when a message marks a part up', () => {
    it('should draw that part with the renderer of its tag', () => {
      render(<p>{tRich('myStore.stockLeft', { left: '3', total: '10' }, { b: chunk => <b>{chunk}</b> })}</p>)
      expect(screen.getByText('3').tagName).toBe('B')
    })
  })
})

describe('StoreTabsBar', () => {
  describe('when discounts are running', () => {
    it('should name their count on the tab and switch tabs on click', () => {
      const onTab = vi.fn()
      render(<StoreTabsBar tabs={['overview', 'discounts']} tab="overview" running={2} onTab={onTab} />)
      expect(screen.getByTestId('store-tab-discounts')).toHaveAccessibleName(/2/)
      fireEvent.click(screen.getByTestId('store-tab-discounts'))
      expect(onTab).toHaveBeenCalledWith('discounts')
    })
  })
})

describe('StoreCurrencySwitch', () => {
  describe('when the currency marks are named on hover', () => {
    it('should name MANA on its own button, with one explanation on hover and no tip from its mark, and still switch', async () => {
      const user = userEvent.setup()
      const onChange = vi.fn()
      render(
        <CurrencyTips>
          <StoreCurrencySwitch currency="usd" onChange={onChange} />
        </CurrencyTips>
      )
      const mana = screen.getByRole('button', { name: 'MANA (what you were paid)' })
      expect(mana.getAttribute('title')).toBe('MANA (what you were paid)')
      await user.hover(mana.querySelector('svg')!)
      expect(screen.queryAllByRole('tooltip')).toEqual([])
      await user.click(mana)
      expect(onChange).toHaveBeenCalledWith('mana')
    })
  })
})

describe('StoreCollectionsPanel', () => {
  const store = stats([collection(1), collection(3, { items: [item(3), item(4, { state: 'unlisted', priceCredits: null })] })])

  describe('when a column header is clicked', () => {
    it('should order the rows by that column', () => {
      render(
        <StoreCollectionsPanel stats={store} currency="mana" windowDays={30} discountFor={() => null} savesByKey={new Map()} hrefs={hrefs} />
      )
      const names = () => screen.getAllByTestId('store-collection-name').map(el => el.textContent)
      expect(names()).toEqual(['Collection 3', 'Collection 1'])
      fireEvent.click(screen.getByTestId('store-sort-collections-name'))
      expect(names()).toEqual(['Collection 1', 'Collection 3'])
    })
  })

  describe('when a collection is opened', () => {
    it('should list its items and offer to put an unlisted one on sale and to issue copies', () => {
      const onList = vi.fn()
      const onIssue = vi.fn()
      render(
        <StoreCollectionsPanel
          stats={store}
          currency="mana"
          windowDays={30}
          discountFor={() => null}
          savesByKey={new Map([[item(4).key, 7]])}
          hrefs={hrefs}
          onList={onList}
          onIssue={onIssue}
          writable={() => true}
        />
      )
      fireEvent.click(screen.getByRole('button', { name: /Collection 3/ }))
      const rows = screen.getAllByTestId('store-item')
      const unlisted = rows.find(row => row.textContent?.includes('Item 4'))!
      expect(within(unlisted).getByTestId('store-item-saves')).toHaveTextContent('7')
      fireEvent.click(within(unlisted).getByTestId('store-item-list'))
      expect(onList).toHaveBeenCalledWith(expect.objectContaining({ name: 'Collection 3' }), expect.objectContaining({ itemId: '4' }))
      expect(within(rows.find(row => row.textContent?.includes('Item 3'))!).queryByTestId('store-item-list')).toBeNull()
      fireEvent.click(within(unlisted).getByTestId('store-item-issue'))
      expect(onIssue).toHaveBeenCalled()
    })
  })

  describe('when the host says nothing about writes', () => {
    it('should offer no item a write', () => {
      render(
        <StoreCollectionsPanel
          stats={store}
          currency="mana"
          windowDays={30}
          discountFor={() => null}
          savesByKey={new Map()}
          hrefs={hrefs}
          onList={() => {}}
          onIssue={() => {}}
        />
      )
      fireEvent.click(screen.getByRole('button', { name: /Collection 3/ }))
      expect(screen.queryByTestId('store-item-list')).toBeNull()
      expect(screen.queryByTestId('store-item-issue')).toBeNull()
    })
  })

  describe('when a collection has a discount running', () => {
    it('should show its cut and how many sold at it', () => {
      render(
        <StoreCollectionsPanel
          stats={store}
          currency="mana"
          windowDays={30}
          discountFor={c => (c.name === 'Collection 1' ? { pct: 25, until: Date.now() + 86_400_000, used: 18, total: 50 } : null)}
          savesByKey={new Map()}
          hrefs={hrefs}
        />
      )
      const discounted = screen.getAllByTestId('store-collection-discount')
      expect(discounted[1]).toHaveTextContent('25')
      expect(discounted[1]).toHaveTextContent('18 of 50')
      expect(discounted[0]).toHaveTextContent('No discount')
    })
  })
})

describe('StoreDiscountsPanel', () => {
  const live: StoreDiscountRow = {
    id: 'd1',
    status: 'active',
    pct: 15,
    collections: ['0xc'],
    name: 'Neon Runners',
    mosaic: null,
    effective: Date.now() - 1000,
    expiration: Date.now() + 86_400_000,
    used: 2,
    total: 50
  }

  describe('when the creator ends a running discount', () => {
    it('should ask first, then end it and show it as ended', async () => {
      const onEnd = vi.fn().mockResolvedValue(undefined)
      render(<StoreDiscountsPanel rows={[live]} loading={false} failed={false} hasSaleable onEnd={onEnd} />)
      fireEvent.click(screen.getByTestId('creator-sale-end'))
      fireEvent.click(screen.getByTestId('creator-sale-end-confirm'))
      await waitFor(() => expect(screen.getByTestId('creator-sale')).toHaveAttribute('data-status', 'cancelled'))
      expect(onEnd).toHaveBeenCalledWith('d1')
    })
  })

  describe('when ending it fails', () => {
    it('should keep it live and say so', async () => {
      render(<StoreDiscountsPanel rows={[live]} loading={false} failed={false} hasSaleable onEnd={() => Promise.reject(new Error('rejected'))} />)
      fireEvent.click(screen.getByTestId('creator-sale-end'))
      fireEvent.click(screen.getByTestId('creator-sale-end-confirm'))
      expect(await screen.findByTestId('creator-sale-end-error')).toBeInTheDocument()
      expect(screen.getByTestId('creator-sale')).toHaveAttribute('data-status', 'active')
    })
  })

  describe('when there are none and nothing can take one', () => {
    it('should say what is missing', () => {
      render(<StoreDiscountsPanel rows={[]} loading={false} failed={false} hasSaleable={false} />)
      expect(screen.getByTestId('store-discounts-empty')).toBeInTheDocument()
    })
  })
})

describe('StoreSalesPanel', () => {
  const now = new Date(2026, 11, 4, 12).getTime()
  const range = resolveRange({ key: '7d' }, now)
  const sale = (at: number, mana: bigint): SaleRow => ({
    id: String(at),
    itemId: '1',
    contractAddress: '0xc',
    buyer: '0xb',
    seller: '0xs',
    price: String(mana * MANA),
    timestamp: at,
    type: 'mint',
    network: 'MATIC',
    tokenId: null
  })

  describe('when the period is compared with the one before it', () => {
    it('should give both totals and the change, in sales and then in earnings', () => {
      render(
        <StoreCurrencyContext.Provider value="mana">
          <StoreSalesPanel
            range={range}
            rows={[sale(range.from! + 1000, 10n), sale(range.from! + 2000, 5n), sale(range.from! + 3000, 5n)]}
            truncated={false}
            fetching={false}
            collections={[]}
            compare="previous"
            onCompare={() => {}}
            comparison={{ rows: [sale(range.from! - 86_400_000, 40n)], truncated: false, isFetching: false }}
            currency="mana"
            rateBook={new Map()}
          />
        </StoreCurrencyContext.Provider>
      )
      expect(screen.getByTestId('store-chart-total')).toHaveTextContent('3')
      expect(screen.getByTestId('store-chart-previous')).toHaveTextContent('+200')
      fireEvent.click(screen.getByTestId('store-chart-metric-earnings'))
      expect(screen.getByTestId('store-chart-total')).toHaveTextContent('20')
      expect(screen.getByTestId('store-chart-previous')).toHaveTextContent('-50')
    })
  })
})

describe('StoreEndConfirm', () => {
  describe('when the wallet refuses under StrictMode', () => {
    it('should say so and let the creator try again', async () => {
      render(
        <StrictMode>
          <StoreEndConfirm onConfirm={() => Promise.reject(new Error('rejected'))} onKeep={() => {}} onEnded={() => {}} />
        </StrictMode>
      )
      fireEvent.click(screen.getByTestId('creator-sale-end-confirm'))
      expect(await screen.findByTestId('creator-sale-end-error')).toBeInTheDocument()
      expect(screen.getByTestId('creator-sale-end-confirm')).not.toBeDisabled()
    })
  })
})

describe('StoreRecentSales', () => {
  const props = {
    rows: [] as SaleRow[],
    page: 0,
    pages: 0,
    onPage: () => {},
    collections: [],
    profiles: undefined,
    profilesLoading: false,
    rateBook: new Map<string, number>(),
    itemHref: () => '#',
    accountHref: () => '#'
  }

  describe('when the first page is still being read', () => {
    it('should say so rather than that nothing sold', () => {
      render(<StoreRecentSales {...props} status="loading" />)
      expect(screen.getByTestId('store-sales-loading')).toBeInTheDocument()
      expect(screen.queryByText('No sales in this period yet.')).toBeNull()
    })
  })

  describe('when the read failed', () => {
    it('should say so and read again on retry', () => {
      const onRetry = vi.fn()
      render(<StoreRecentSales {...props} status="failed" onRetry={onRetry} />)
      expect(screen.getByRole('alert')).toHaveTextContent('Sales could not be loaded right now.')
      expect(screen.queryByText('No sales in this period yet.')).toBeNull()
      fireEvent.click(screen.getByRole('button', { name: 'Try again' }))
      expect(onRetry).toHaveBeenCalledTimes(1)
    })
  })

  describe('when the period had no sales', () => {
    it('should say nothing sold', () => {
      render(<StoreRecentSales {...props} status="ready" />)
      expect(screen.getByText('No sales in this period yet.')).toBeInTheDocument()
    })
  })
})
