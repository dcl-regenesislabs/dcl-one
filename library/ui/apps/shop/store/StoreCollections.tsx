// from: shop@053885fd:app/src/pages/MyStore.tsx (Sparkline, CollectionRow, the collections panel, sortCollections,
//       storedSort/rememberSort, issued)
// The store's collections: one row each with its discount, how much of the run is claimed, what it earned and its
// sales across the window, opening onto its items.

import { useMemo, useState, type AnchorHTMLAttributes, type ComponentType } from 'react'
import { Button } from '../../../components/Button/Button'
import { Dropdown } from '../../../components/Dropdown/Dropdown'
import { ProgressBar } from '../../../components/ProgressBar/ProgressBar'
import {
  GeneralDownArrow,
  GeneralExternalLink,
  GeneralFavorites
} from '../../../foundations/icons/general'
import { t } from '../../../../shop/discovery/intl'
import {
  rarityColor,
  rarityDescription,
  rarityLabel,
  rarityMedia
} from '../../../../shop/discovery/lib/rarity'
import { weiOf } from '../../../../shop/market/sales'
import type { StoreCollection, StoreItem, StoreStats } from '../../../../shop/market/storeStats'
import { nextSort, sortRows, type ColumnSort, type SortDir } from '../../../../shop/market/tableSort'
import type { StoreCurrency } from '../../../../shop/market/manaUsd'
import { ShopCollectionMosaic } from '../ShopCollection'
import { ShopCreditsAmount } from '../ShopCurrencyAmount'
import { ShopSaleTimer } from '../ShopOfferStatus'
import { ShopSaleTag } from '../ShopSaleTag'
import { StoreAmount, StoreMana } from './StoreFigures'
import { StoreListFoot, StoreSortHeader } from './StorePanel'
import { tRich } from './format'
import styles from './MyStore.module.css'

/** The router's link, passed in so in-app links navigate under any router. */
export type StoreLinkProps = AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }
export type StoreLinkComponent = ComponentType<StoreLinkProps>

const PlainLink: StoreLinkComponent = props => <a {...props} />

/** A discount running on a collection, as its row shows it. */
export type StoreCollectionDiscount = {
  /** Percent off, 1–100. */
  pct: number
  /** When it ends, in milliseconds. */
  until: number
  used: number
  /** The cap on copies sold at the discount; null when it has none. */
  total: number | null
}

/** Copies that exist without ever having been sold: issued straight to someone. */
export function issuedDirectly(item: StoreItem): number | null {
  if (item.lifetimeSold == null) return null
  const gap = item.minted - item.lifetimeSold
  return gap > 0 ? gap : null
}

/**
 * The collection's sales across the window, drawn to its own peak: the question each row answers is "is this
 * picking up or dying", not "is this bigger than the row above". A run of zeroes draws the baseline.
 */
export function StoreSparkline({ series }: { series: number[] }) {
  const peak = Math.max(...series, 0)
  const step = series.length > 1 ? 92 / (series.length - 1) : 0
  const y = (n: number) => (peak === 0 ? 27 : 27 - (n / peak) * 22)
  const line = series.map((n, i) => `${(2 + i * step).toFixed(1)} ${y(n).toFixed(1)}`).join(' L ')
  if (peak === 0) {
    return (
      <svg className={styles.spark} viewBox="0 0 96 30" role="img" aria-label={t('myStore.trendNone')}>
        <path d="M2 27 L94 27" fill="none" className={styles.gridLine} strokeWidth="2" strokeLinecap="round" />
      </svg>
    )
  }
  return (
    <svg className={styles.spark} viewBox="0 0 96 30" role="img" aria-label={t('myStore.trendAria', { n: peak })}>
      <path d={`M ${line} L 94 29 L 2 29 Z`} fill="var(--dcl-primary-primary)" fillOpacity="0.14" />
      <path
        d={`M ${line}`}
        fill="none"
        stroke="var(--dcl-primary-primary)"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  )
}

type Sort = 'sold' | 'earned' | 'newest' | 'name'
type CollectionColumn = 'name' | 'claimed' | 'earnings' | 'sold'
const SORTS: Sort[] = ['sold', 'earned', 'newest', 'name']
const SORT_KEY = 'shop.my-store.sort'
/** A prolific creator has dozens of collections; the list opens on a page of them. */
export const COLLECTIONS_SHOWN = 8

/** The order the creator last chose, remembered per browser. A browser that will not store it opens on the default. */
function storedSort(): Sort {
  try {
    const saved = localStorage.getItem(SORT_KEY)
    return SORTS.includes(saved as Sort) ? (saved as Sort) : 'sold'
  } catch {
    return 'sold'
  }
}

function rememberSort(sort: Sort): void {
  try {
    localStorage.setItem(SORT_KEY, sort)
  } catch {
    // Not a reason to refuse the sort.
  }
}

/** How the collections list is ordered. `newest` only appears when the source dates the items. */
function sortCollections(collections: StoreCollection[], by: Sort, currency: StoreCurrency): StoreCollection[] {
  const sorted = [...collections]
  if (by === 'name') return sorted.sort((a, b) => a.name.localeCompare(b.name))
  if (by === 'earned') return sortRows(sorted, c => (currency === 'usd' ? c.earningsUsd : c.earningsWei), 'desc')
  if (by === 'newest') return sorted.sort((a, b) => (b.createdAt ?? 0) - (a.createdAt ?? 0))
  return sorted.sort((a, b) => b.sold - a.sold || a.name.localeCompare(b.name))
}

function DiscountCell({ discount }: { discount: StoreCollectionDiscount | null }) {
  return (
    <span className={styles.discountCell} data-testid="store-collection-discount">
      {discount ? (
        <>
          <span className={styles.discountTop}>
            <ShopSaleTag pct={discount.pct} />
            <ShopSaleTimer until={discount.until} />
          </span>
          <span className={styles.discountFoot}>
            {discount.total != null
              ? t('myStore.discountUsed', { used: discount.used, total: discount.total })
              : t('myStore.discountUsedUncapped', { used: discount.used })}
          </span>
        </>
      ) : (
        t('myStore.noDiscountShort')
      )}
    </span>
  )
}

function ItemRow({
  item,
  href,
  saves,
  onIssue,
  onList,
  Link
}: {
  item: StoreItem
  href: string
  saves: number
  onIssue?: () => void
  /** Puts an item that is not listed on sale in the Shop, for credits. */
  onList?: () => void
  Link: StoreLinkComponent
}) {
  const sentDirectly = issuedDirectly(item)
  const run = item.minted + item.left
  return (
    <div className={styles.itemRow} data-testid="store-item">
      <span className={styles.itemThumb} style={{ backgroundImage: rarityMedia(item.rarity) }}>
        {item.thumbnail ? <img src={item.thumbnail} alt="" loading="lazy" /> : null}
      </span>
      <span className={styles.itemCell}>
        <Link className={styles.itemName} href={href} title={item.name}>
          {item.name}
        </Link>
        <span className={styles.itemMeta}>
          <span
            className={styles.rarityChip}
            style={{ background: rarityColor(item.rarity) }}
            title={rarityDescription(item.rarity)}
          >
            {rarityLabel(item.rarity)}
          </span>
          <span className={styles.itemState} data-state={item.state}>
            {item.state === 'soldout' ? null : item.state === 'unlisted' ? (
              t('myStore.stateUnlisted')
            ) : item.state === 'unknown' ? (
              t('myStore.stateUnknown')
            ) : (
              <>
                <span className={styles.onSaleFor}>{t('myStore.onSaleFor')}</span>
                {item.manaWei ? (
                  <StoreMana wei={weiOf(item.manaWei)} size={12} />
                ) : (
                  <ShopCreditsAmount credits={item.priceCredits ?? 0} size={12} />
                )}
              </>
            )}
          </span>
          {onList && item.state === 'unlisted' && item.left > 0 ? (
            <Button variant="inline" className={styles.issue} onClick={onList} data-testid="store-item-list">
              {t('myStore.putOnSale')}
            </Button>
          ) : null}
          {onIssue && item.left > 0 ? (
            <Button variant="inline" className={styles.issue} onClick={onIssue} data-testid="store-item-issue">
              {t('myStore.issueCopies')}
            </Button>
          ) : null}
        </span>
      </span>
      <span className={styles.itemNum}>
        {item.sold.toLocaleString('en-US')}
        <small> {t('myStore.sold')}</small>
      </span>
      <span className={styles.saves} data-testid="store-item-saves" title={t('myStore.savesHint', { count: saves })}>
        <GeneralFavorites size={14} aria-hidden />
        {saves.toLocaleString('en-US')}
      </span>
      <ProgressBar
        className={styles.run}
        value={item.minted}
        max={Math.max(1, run)}
        aria-label={t('myStore.runAria', { minted: item.minted, total: run })}
      />
      <span
        className={styles.stockCell}
        title={
          item.lifetimeSold == null
            ? undefined
            : t('myStore.runBreakdown', {
                total: run,
                sold: item.lifetimeSold,
                sent: item.minted - item.lifetimeSold,
                left: item.left
              })
        }
      >
        <span className={styles.stock} data-out={item.left === 0} data-testid="store-item-stock">
          {tRich(
            item.left === 0 ? 'myStore.stockNone' : 'myStore.stockLeft',
            { left: item.left.toLocaleString('en-US'), total: run.toLocaleString('en-US') },
            { b: chunk => <b>{chunk}</b> }
          )}
        </span>
        {sentDirectly ? (
          <span className={styles.issued} data-testid="store-item-issued">
            {t('myStore.sentDirectly', { count: sentDirectly.toLocaleString('en-US') })}
          </span>
        ) : null}
      </span>
    </div>
  )
}

function CollectionRow({
  collection,
  discount,
  savesByKey,
  open,
  onToggle,
  hrefs,
  onManage,
  onIssue,
  onList,
  writable,
  Link
}: {
  collection: StoreCollection
  discount: StoreCollectionDiscount | null
  savesByKey: ReadonlyMap<string, number>
  open: boolean
  onToggle: () => void
  hrefs: StoreCollectionHrefs
  onManage: () => void
  onIssue?: (item: StoreItem) => void
  onList?: (item: StoreItem) => void
  writable: (item: StoreItem) => boolean
  Link: StoreLinkComponent
}) {
  const panelId = `store-items-${collection.contractAddress}`
  const listed = collection.listed + collection.classic
  return (
    <>
      <div className={styles.collRow} data-testid="store-collection" data-exhausted={collection.exhausted || undefined}>
        <button
          type="button"
          className={styles.toggle}
          aria-expanded={open}
          aria-controls={panelId}
          aria-label={t(open ? 'myStore.collapse' : 'myStore.expand', { name: collection.name })}
          onClick={onToggle}
          data-testid="store-collection-toggle"
        >
          <GeneralDownArrow size={16} aria-hidden />
        </button>
        <span className={styles.mosaic} data-testid="store-collection-thumb">
          <ShopCollectionMosaic
            items={collection.items.map(item => ({ id: item.key, thumbnail: item.thumbnail, rarity: item.rarity }))}
          />
        </span>
        <span className={styles.collName}>
          <span className={styles.nameLine}>
            <Link href={hrefs.collection(collection)} data-testid="store-collection-name">
              {collection.name}
            </Link>
            {collection.exhausted ? (
              <span className={styles.soldOutChip} data-testid="store-collection-soldout">
                {t('myStore.collExhausted')}
              </span>
            ) : null}
          </span>
          <span className={styles.collMeta}>
            {t('myStore.itemsCount', { count: collection.items.length })}
            {collection.listed > 0 ? ` · ${t('myStore.listedCount', { count: collection.listed })}` : ''}
            {!collection.exhausted && collection.soldOut > 0
              ? ` · ${t('myStore.soldOutCount', { count: collection.soldOut })}`
              : ''}
          </span>
        </span>
        <DiscountCell discount={discount} />
        {/* How much of the run has gone, not what sold in the window: the trend further along answers for the window. */}
        <span className={styles.claimed} data-testid="store-collection-claimed">
          {collection.claimed.toLocaleString('en-US')}/{collection.runTotal.toLocaleString('en-US')}
        </span>
        <span className={styles.earned} data-testid="store-collection-earned">
          <StoreAmount wei={collection.earningsWei} usd={collection.earningsUsd} />
        </span>
        <span className={styles.sparkCell}>
          <StoreSparkline series={collection.trend} />
        </span>
        <a
          className={styles.manage}
          href={hrefs.manage(collection)}
          target="_blank"
          rel="noopener noreferrer"
          onClick={onManage}
          data-testid="store-manage"
        >
          {t('myStore.manage')}
          <GeneralExternalLink size={14} aria-hidden />
        </a>
      </div>
      {open ? (
        <div className={styles.items} id={panelId} data-testid="store-items">
          <div className={styles.collStats} data-testid="store-collection-stats">
            <span>
              <b>
                <StoreAmount wei={collection.earningsWei} usd={collection.earningsUsd} />
              </b>
              {t('myStore.collEarned')}
            </span>
            <span>
              <b>{collection.sold.toLocaleString('en-US')}</b>
              {t('myStore.collSold')}
            </span>
            <span>
              <b>{collection.items.length}</b>
              {t('myStore.collItems', { count: collection.items.length })}
            </span>
            <span>
              <b>{listed}</b>
              {t('myStore.collListed')}
            </span>
          </div>
          {collection.items.map(item => (
            <ItemRow
              key={item.key}
              item={item}
              href={hrefs.item(collection, item)}
              saves={savesByKey.get(item.key) ?? 0}
              onIssue={onIssue && writable(item) ? () => onIssue(item) : undefined}
              onList={onList && writable(item) ? () => onList(item) : undefined}
              Link={Link}
            />
          ))}
        </div>
      ) : null}
    </>
  )
}

export type StoreCollectionHrefs = {
  collection: (collection: StoreCollection) => string
  item: (collection: StoreCollection, item: StoreItem) => string
  /** The collection in the creators app, opened in a new tab. */
  manage: (collection: StoreCollection) => string
}

type Track = (event: string, props?: Record<string, unknown>) => void

/**
 * The collections panel: its title and count, the order picker and the way into a discount, the list with its
 * sortable columns, one page of rows at a time.
 */
export function StoreCollectionsPanel({
  stats,
  currency,
  windowDays,
  discountFor,
  savesByKey,
  hrefs,
  onCreateDiscount,
  onIssue,
  onList,
  writable = () => false,
  onTrack = () => {},
  linkComponent: Link = PlainLink
}: {
  stats: StoreStats
  currency: StoreCurrency
  /** How long the period is, for the trend column's name; null for all time. */
  windowDays: number | null
  discountFor: (collection: StoreCollection) => StoreCollectionDiscount | null
  savesByKey: ReadonlyMap<string, number>
  hrefs: StoreCollectionHrefs
  /** Offered when the creator can run a discount on one of these collections. */
  onCreateDiscount?: () => void
  /** Offered when someone is signed in to issue copies as. */
  onIssue?: (collection: StoreCollection, item: StoreItem) => void
  /** Offered when someone is signed in to list as: puts an unlisted item on sale in the Shop. */
  onList?: (collection: StoreCollection, item: StoreItem) => void
  /**
   * Whether an item takes writes here (issue, list). An item known only from the public feeds is shown but has no
   * established write target, so its row stays read-only. Without it, no row takes writes.
   */
  writable?: (collection: StoreCollection, item: StoreItem) => boolean
  onTrack?: Track
  linkComponent?: StoreLinkComponent
}) {
  const [sort, setSort] = useState<Sort>(storedSort)
  // A header click overrides the dropdown until the dropdown is used again.
  const [columnSort, setColumnSort] = useState<ColumnSort<CollectionColumn> | null>(null)
  const [page, setPage] = useState(0)
  // A set, not one id: opening a second collection to compare it with the first should not close the first.
  const [open, setOpen] = useState<ReadonlySet<string>>(() => new Set())

  const sorted = useMemo(() => {
    if (!columnSort) return sortCollections(stats.collections, sort, currency)
    const value = {
      name: (c: StoreCollection) => c.name,
      claimed: (c: StoreCollection) => c.claimed,
      earnings: (c: StoreCollection) => (currency === 'usd' ? c.earningsUsd : c.earningsWei),
      sold: (c: StoreCollection) => c.sold
    }[columnSort.key]
    return sortRows(stats.collections, value, columnSort.dir)
  }, [stats.collections, sort, columnSort, currency])
  const pages = Math.max(1, Math.ceil(sorted.length / COLLECTIONS_SHOWN))
  // Clamped on read: a shorter period can leave the kept page past the end.
  const shownPage = Math.min(page, pages - 1)
  const shown = sorted.slice(shownPage * COLLECTIONS_SHOWN, (shownPage + 1) * COLLECTIONS_SHOWN)

  const columns: ([CollectionColumn, string, SortDir] | null)[] = [
    ['name', t('myStore.colCollection'), 'asc'],
    null,
    ['claimed', t('myStore.colClaimed'), 'desc'],
    ['earnings', t('myStore.colEarnings'), 'desc'],
    ['sold', windowDays ? t('myStore.colTrend', { days: windowDays }) : t('myStore.colTrendAll'), 'desc']
  ]

  return (
    <section className={styles.panel} aria-labelledby="store-coll-h">
      <div className={styles.panelHead} data-align="center">
        <h2 className={styles.panelTitle} id="store-coll-h">
          {t('myStore.collectionsCount', { count: stats.collections.length })}
        </h2>
        <div className={styles.headActions}>
          {stats.collections.length > 1 ? (
            <Dropdown<Sort>
              label={t('myStore.sortBy')}
              labelHidden
              variant="dark"
              options={[
                { value: 'sold', label: t('myStore.sortSold') },
                { value: 'earned', label: t('myStore.sortEarned') },
                ...(stats.collections.some(c => c.createdAt)
                  ? [{ value: 'newest' as const, label: t('myStore.sortNewest') }]
                  : []),
                { value: 'name', label: t('myStore.sortName') }
              ]}
              value={columnSort ? null : sort}
              placeholder={t('myStore.sortCustom')}
              onChange={value => {
                onTrack('Shop Sorted Store Collections', { sort: value })
                setSort(value)
                setColumnSort(null)
                setPage(0)
                rememberSort(value)
              }}
            />
          ) : null}
          {onCreateDiscount ? (
            <Button size="sm" onClick={onCreateDiscount} data-testid="store-new-discount">
              <span aria-hidden>🔥</span>
              {t('myStore.newDiscount')}
            </Button>
          ) : null}
        </div>
      </div>
      {stats.collections.length === 0 ? (
        <p className={styles.empty}>{t('myStore.noCollections')}</p>
      ) : (
        <div className={styles.list}>
          <div className={styles.colHead}>
            <span />
            <span />
            {columns.map((column, index) =>
              column ? (
                <span key={column[0]}>
                  <StoreSortHeader
                    label={column[1]}
                    dir={columnSort?.key === column[0] ? columnSort.dir : undefined}
                    testId={`store-sort-collections-${column[0]}`}
                    onSort={() => {
                      const next = nextSort(columnSort, column[0], column[2])
                      onTrack('Shop Sorted Store Table', { table: 'collections', column: next.key, direction: next.dir })
                      setColumnSort(next)
                      setPage(0)
                    }}
                  />
                </span>
              ) : (
                <span key={`plain-${index}`}>{t('myStore.colDiscounts')}</span>
              )
            )}
            <span>{t('myStore.colActions')}</span>
          </div>
          {shown.map(collection => (
            <CollectionRow
              key={collection.contractAddress}
              collection={collection}
              discount={discountFor(collection)}
              savesByKey={savesByKey}
              open={open.has(collection.contractAddress)}
              onToggle={() => {
                if (!open.has(collection.contractAddress)) {
                  onTrack('Shop Expanded Store Collection', {
                    contract_address: collection.contractAddress,
                    items: collection.items.length,
                    exhausted: collection.exhausted
                  })
                }
                setOpen(current => {
                  const next = new Set(current)
                  if (!next.delete(collection.contractAddress)) next.add(collection.contractAddress)
                  return next
                })
              }}
              hrefs={hrefs}
              onManage={() =>
                onTrack('Shop Clicked Store Action', {
                  action: 'manage_collection',
                  contract_address: collection.contractAddress
                })
              }
              onIssue={onIssue ? item => onIssue(collection, item) : undefined}
              onList={onList ? item => onList(collection, item) : undefined}
              writable={item => writable(collection, item)}
              Link={Link}
            />
          ))}
        </div>
      )}
      {stats.collections.length > 0 ? (
        <StoreListFoot
          name="collections"
          page={shownPage}
          pages={pages}
          onPage={next => {
            onTrack('Shop Paged Store Table', { table: 'collections', page: next + 1 })
            setPage(next)
          }}
          summary={
            <span data-testid="store-showing">
              {t('myStore.showingOf', {
                shown: shown.length.toLocaleString('en-US'),
                total: stats.collections.length.toLocaleString('en-US')
              })}
              {stats.breakdownPartial
                ? ` · ${t('myStore.soldPartial', { n: stats.fetched.toLocaleString('en-US') })}`
                : ''}
            </span>
          }
        />
      ) : null}
    </section>
  )
}
