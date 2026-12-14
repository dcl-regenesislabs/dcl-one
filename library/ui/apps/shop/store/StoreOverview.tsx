// from: shop@053885fd:app/src/pages/MyStore.tsx (the overview: the tiles, best-selling items and recent sales)

import { useContext, useMemo, useState, type ReactNode } from 'react'
import { Button } from '../../../components/Button/Button'
import { Skeleton } from '../../../components/Skeleton/Skeleton'
import { GeneralExternalLink } from '../../../foundations/icons/general'
import { t } from '../../../../shop/discovery/intl'
import { rarityMedia } from '../../../../shop/discovery/lib/rarity'
import { usdOfSale, type RateBook, type StoreCurrency } from '../../../../shop/market/manaUsd'
import { weiOf, type SaleRow } from '../../../../shop/market/sales'
import { bestSellers, type Delta } from '../../../../shop/market/storeMetrics'
import type { RangeKey } from '../../../../shop/market/storeRange'
import type { StoreCollection, StoreStats } from '../../../../shop/market/storeStats'
import { nextSort, sortRows, type ColumnSort, type SortDir } from '../../../../shop/market/tableSort'
import {
  hasDelta,
  StoreAmount,
  StoreCurrencyContext,
  StoreDelta,
  StoreEstimate,
  StoreTile,
  StoreTileAction,
  StoreTileUnit
} from './StoreFigures'
import {
  StoreEmpty,
  StoreFeed,
  StoreItemCell,
  StoreListFoot,
  StoreMoney,
  StorePanel,
  StorePerson,
  StoreRank,
  StoreSaleKind,
  StoreSortHeader
} from './StorePanel'
import type { StoreLinkComponent } from './StoreCollections'
import { ago, personName } from './format'
import styles from './MyStore.module.css'

type Track = (event: string, props?: Record<string, unknown>) => void

/** The four figures on top of the overview. */
export function StoreTiles({
  stats,
  trend,
  earningsDelta,
  period,
  running,
  onOpenDiscounts
}: {
  stats: StoreStats
  trend: { sold: Delta | null }
  /** The earnings' movement in the page's currency: in dollars it compares dollars. */
  earningsDelta: Delta | null
  period: RangeKey
  running: number
  /** Offered when the discounts have their own tab to open. */
  onOpenDiscounts?: () => void
}) {
  const items = stats.collections.reduce((n, c) => n + c.items.length, 0)
  return (
    <section className={styles.tiles} aria-label={t('myStore.summaryAria')}>
      <StoreTile
        label={t('myStore.tileSold')}
        testId="store-tile-sold"
        mark="🛍️"
        value={<span data-testid="store-sold">{stats.sold.toLocaleString('en-US')}</span>}
        foot={
          <>
            <StoreDelta delta={trend.sold} period={period} />
            {!hasDelta(trend.sold) &&
              (stats.sold === 0
                ? t('myStore.tileSoldNone')
                : stats.resales === 0
                  ? t('myStore.tileSoldFootMintsOnly', { mints: stats.mints })
                  : t('myStore.tileSoldFoot', { mints: stats.mints, resales: stats.resales }))}
          </>
        }
      />
      <StoreTile
        label={t('myStore.tileEarnings')}
        mark="💰"
        testId="store-tile-earnings"
        value={
          <span data-testid="store-earnings" className={styles.money}>
            <StoreAmount wei={stats.earningsWei} usd={stats.earningsUsd} />
            <EarningsUnit />
          </span>
        }
        foot={
          <>
            <StoreDelta delta={earningsDelta} period={period} />
            {stats.partial ? (
              <>
                <StoreEstimate /> {t('myStore.tileEarningsPartial')}
              </>
            ) : hasDelta(earningsDelta) ? null : (
              t('myStore.tileEarningsFoot')
            )}
          </>
        }
      />
      <StoreTile
        label={t('myStore.tileListed')}
        testId="store-tile-listed"
        mark="🏷️"
        value={
          <>
            {stats.listed + stats.classic}
            <StoreTileUnit>{t('myStore.ofTotal', { n: items })}</StoreTileUnit>
          </>
        }
        foot={items === 0 ? t('myStore.tileListedNone') : t('myStore.tileListedFoot', { count: stats.neverListed })}
      />
      <StoreTile
        label={t('myStore.tileDiscounts')}
        testId="store-tile-discounts"
        mark="🔥"
        value={<span data-testid="store-discounts">{running}</span>}
        foot={running === 0 ? t('myStore.tileDiscountsNone') : onOpenDiscounts ? undefined : t('myStore.tileDiscountsFoot')}
        action={
          running > 0 && onOpenDiscounts ? (
            <StoreTileAction onClick={onOpenDiscounts} testId="store-discounts-open">
              {t('myStore.tileDiscountsOpen')}
              <span aria-hidden>›</span>
            </StoreTileAction>
          ) : null
        }
      />
    </section>
  )
}

/** "MANA" after a MANA figure; nothing after dollars, whose sign is already in front. Read from the amount's own context. */
function EarningsUnit() {
  const currency = useContext(StoreCurrencyContext)
  return currency === 'usd' ? null : <StoreTileUnit>{t('myStore.manaUnit')}</StoreTileUnit>
}

type BestColumn = 'name' | 'collection' | 'sold' | 'earnings'
const BEST_PER_PAGE = 5

/**
 * What is selling across the store. Over all time the best seller is the item that brought in the most; over a
 * week or a month, copies are the better read. Either way a header click overrides it.
 */
export function StoreBestSellers({
  stats,
  period,
  currency,
  itemUsd,
  itemHref,
  onTrack = () => {}
}: {
  stats: StoreStats
  period: RangeKey
  currency: StoreCurrency
  /** Dollars each item brought in, by item key; read only in dollars. */
  itemUsd: ReadonlyMap<string, number>
  itemHref: (contractAddress: string, itemId: string) => string
  onTrack?: Track
}) {
  const [sort, setSort] = useState<ColumnSort<BestColumn> | null>(null)
  const [page, setPage] = useState(0)
  const inForce: ColumnSort<BestColumn> | null = sort ?? (period === 'all' ? { key: 'earnings', dir: 'desc' } : null)
  const best = useMemo(() => {
    const entries = bestSellers(stats.collections, Infinity)
    const value = {
      name: (e: (typeof entries)[number]) => e.name,
      collection: (e: (typeof entries)[number]) => e.collectionName,
      sold: (e: (typeof entries)[number]) => e.sold,
      earnings: (e: (typeof entries)[number]) =>
        currency === 'usd' ? (itemUsd.get(e.key.toLowerCase()) ?? null) : e.earnedWei
    }
    // The rank is the position in the default order, taken before any header sort and carried with the row.
    const byDefault = period === 'all' ? sortRows(entries, value.earnings, 'desc') : entries
    const ranked = byDefault.map((entry, index) => ({ ...entry, rank: index + 1 }))
    return sort ? sortRows(ranked, value[sort.key], sort.dir) : ranked
  }, [stats.collections, sort, currency, itemUsd, period])
  const pages = Math.max(1, Math.ceil(best.length / BEST_PER_PAGE))
  const shownPage = Math.min(page, pages - 1)
  const shown = best.slice(shownPage * BEST_PER_PAGE, (shownPage + 1) * BEST_PER_PAGE)
  const dirOf = (key: BestColumn) => (inForce?.key === key ? inForce.dir : undefined)
  const header = (key: BestColumn, label: string, first: SortDir, align?: 'right') => (
    <StoreSortHeader
      label={label}
      dir={dirOf(key)}
      align={align}
      testId={`store-sort-best-${key}`}
      onSort={() => {
        const next = nextSort(inForce, key, first)
        onTrack('Shop Sorted Store Table', { table: 'best_sellers', column: next.key, direction: next.dir })
        setSort(next)
        setPage(0)
      }}
    />
  )
  return (
    <StorePanel
      title={t('myStore.bestSellers')}
      titleId="store-best-h"
      sub={
        <>
          {t('myStore.bestSellersSub', { n: best.length })}
          {stats.breakdownPartial ? ` · ${t('myStore.soldPartial', { n: stats.fetched.toLocaleString('en-US') })}` : ''}
        </>
      }
    >
      {best.length === 0 ? (
        <StoreEmpty>{t('myStore.noBestSellers')}</StoreEmpty>
      ) : (
        <StoreFeed
          compact
          minWidth={500}
          columns={[
            {
              key: 'name',
              width: '46%',
              sort: dirOf('name'),
              head: (
                <StoreRank rank="#">{header('name', t('myStore.colItem'), 'asc')}</StoreRank>
              )
            },
            { key: 'collection', width: '26%', sort: dirOf('collection'), head: header('collection', t('myStore.colCollection'), 'asc') },
            { key: 'sold', width: '72px', align: 'center', sort: dirOf('sold'), head: header('sold', t('myStore.colSold'), 'desc') },
            {
              key: 'earnings',
              width: '96px',
              align: 'right',
              sort: dirOf('earnings'),
              head: header('earnings', t('myStore.colEarnings'), 'desc', 'right')
            }
          ]}
        >
          {shown.map(entry => (
            <tr key={entry.key} data-testid="store-best">
              <td>
                <StoreRank rank={entry.rank}>
                  <StoreItemCell
                    href={itemHref(entry.contractAddress, entry.itemId)}
                    name={entry.name}
                    thumbnail={entry.thumbnail}
                    backdrop={rarityMedia(entry.rarity)}
                    testId="store-best-item"
                    onOpen={() =>
                      onTrack('Shop Clicked Store Action', { action: 'open_item', table: 'best_sellers', rank: entry.rank })
                    }
                  />
                </StoreRank>
              </td>
              <td data-dim>{entry.collectionName}</td>
              <td data-align="center" data-testid="store-best-sold" style={{ fontWeight: 600 }}>
                {entry.sold.toLocaleString('en-US')}
              </td>
              <td data-money>
                <StoreMoney>
                  <StoreAmount wei={entry.earnedWei} usd={itemUsd.get(entry.key.toLowerCase()) ?? null} />
                </StoreMoney>
              </td>
            </tr>
          ))}
        </StoreFeed>
      )}
      <StoreListFoot
        name="best"
        page={shownPage}
        pages={pages}
        onPage={next => {
          onTrack('Shop Paged Store Table', { table: 'best_sellers', page: next + 1 })
          setPage(next)
        }}
      />
    </StorePanel>
  )
}

export type StoreProfiles = ReadonlyMap<string, { name?: string | null; face?: string | null }>

/** The latest sales across the store, one page at a time from the host's read. */
export function StoreRecentSales({
  rows,
  page,
  pages,
  onPage,
  collections,
  profiles,
  profilesLoading,
  rateBook,
  itemHref,
  accountHref,
  viewAll,
  status = 'ready',
  onRetry,
  onTrack = () => {}
}: {
  rows: SaleRow[]
  page: number
  pages: number
  /** The host's read: still out with no page to show, failed with none, or ready (rows, or none in the period). */
  status?: 'loading' | 'failed' | 'ready'
  /** Asks the host to read the page again after a failure. */
  onRetry?: () => void
  onPage: (page: number) => void
  collections: StoreCollection[]
  /** Buyers' names and faces by lowercased address. */
  profiles: StoreProfiles | undefined
  /** While true the buyer cell holds its place instead of showing a bare address that a name then replaces. */
  profilesLoading: boolean
  rateBook: RateBook
  itemHref: (contractAddress: string, itemId: string) => string
  accountHref: (address: string) => string
  /** The full history, where it can be filtered. */
  viewAll?: { href: string; linkComponent: StoreLinkComponent }
  onTrack?: Track
}) {
  return (
    <StorePanel
      title={t('myStore.recentSales')}
      titleId="store-feed-h"
      sub={t('myStore.recentSalesSub')}
      actions={
        viewAll ? (
          <viewAll.linkComponent
            className={styles.viewAll}
            href={viewAll.href}
            onClick={() => onTrack('Shop Clicked Store Action', { action: 'view_all_sales' })}
          >
            {t('myStore.viewAll')}
            <GeneralExternalLink size={14} aria-hidden />
          </viewAll.linkComponent>
        ) : null
      }
    >
      {rows.length === 0 && status === 'loading' ? (
        <StoreEmpty testId="store-sales-loading">{t('myStore.salesLoading')}</StoreEmpty>
      ) : rows.length === 0 && status === 'failed' ? (
        <div className={styles.failed} role="alert" data-testid="store-sales-error">
          <StoreEmpty>{t('myStore.salesError')}</StoreEmpty>
          {onRetry ? (
            <Button size="sm" variant="secondary" onClick={onRetry}>
              {t('myStore.retry')}
            </Button>
          ) : null}
        </div>
      ) : rows.length === 0 ? (
        <StoreEmpty>{t('myStore.noSales')}</StoreEmpty>
      ) : (
        <StoreFeed
          compact
          minWidth={580}
          columns={[
            { key: 'item', width: '34%', head: t('myStore.colItem') },
            { key: 'collection', width: '22%', head: t('myStore.colCollection') },
            { key: 'price', width: '70px', align: 'right', head: t('myStore.colPrice') },
            { key: 'buyer', width: '140px', head: t('myStore.colBuyer') },
            { key: 'date', width: '76px', head: t('myStore.colDate') }
          ]}
        >
          {rows.map(row => {
            const collection = collections.find(c => c.contractAddress === row.contractAddress.toLowerCase())
            const item = collection?.items.find(i => i.itemId === row.itemId)
            const buyer = profiles?.get(row.buyer.toLowerCase())
            return (
              <tr key={row.id} data-testid="store-sale">
                <td>
                  <StoreItemCell
                    href={row.itemId ? itemHref(row.contractAddress, row.itemId) : undefined}
                    name={item?.name ?? collection?.name ?? row.itemId ?? t('myStore.unknownItem')}
                    thumbnail={item?.thumbnail}
                    backdrop={rarityMedia(item?.rarity)}
                    below={<StoreSaleKind kind={row.type} />}
                    testId="store-sale-item"
                    onOpen={() => onTrack('Shop Clicked Store Action', { action: 'open_item', table: 'recent_sales' })}
                  />
                </td>
                <td data-dim>{collection?.name ?? '—'}</td>
                <td data-money>
                  <StoreMoney>
                    <StoreAmount wei={weiOf(row.price)} usd={usdOfSale(row, rateBook)} />
                  </StoreMoney>
                </td>
                <td>
                  {profilesLoading ? (
                    <span className={styles.buyer} aria-hidden>
                      <Skeleton className={styles.face} tone="overlay" />
                    </span>
                  ) : (
                    <StorePerson
                      href={accountHref(row.buyer)}
                      name={personName(row.buyer, buyer?.name)}
                      face={buyer?.face ?? undefined}
                      testId="store-sale-buyer"
                      onOpen={() => onTrack('Shop Clicked Store Action', { action: 'open_buyer', table: 'recent_sales' })}
                    />
                  )}
                </td>
                <td data-dim>{ago(row.timestamp)}</td>
              </tr>
            )
          })}
        </StoreFeed>
      )}
      <StoreListFoot
        name="sales"
        page={page}
        pages={pages}
        onPage={next => {
          onTrack('Shop Paged Store Table', { table: 'recent_sales', page: next + 1 })
          onPage(next)
        }}
      />
    </StorePanel>
  )
}

export function StoreDuo({ children }: { children: ReactNode }) {
  return <div className={styles.duo}>{children}</div>
}
