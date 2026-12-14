// from: shop@053885fd:app/src/pages/MyStore.tsx (the audience: collectors, royalties, the resales list, your buyers
//       and top owners)

import { useEffect, useMemo, useState } from 'react'
import { Button } from '../../../components/Button/Button'
import { GeneralDownArrow } from '../../../foundations/icons/general'
import { t } from '../../../../shop/discovery/intl'
import { rarityMedia } from '../../../../shop/discovery/lib/rarity'
import { usdOfSale, type RateBook } from '../../../../shop/market/manaUsd'
import { weiOf } from '../../../../shop/market/sales'
import { royaltyOf, type RoyaltyRow, type TopOwner, type TopOwnersSort } from '../../../../shop/market/storeAudience'
import type { Buyer, Collectors, Delta } from '../../../../shop/market/storeMetrics'
import type { RangeKey } from '../../../../shop/market/storeRange'
import type { StoreItem, StoreStats } from '../../../../shop/market/storeStats'
import { nextSort, sortRows, type ColumnSort, type SortDir } from '../../../../shop/market/tableSort'
import { ShopManaMark } from '../ShopManaMark'
import {
  hasDelta,
  StoreAmount,
  StoreDelta,
  StoreEstimate,
  StoreMana,
  StoreTile,
  StoreTileAction,
  StoreTileUnit
} from './StoreFigures'
import type { StoreProfiles } from './StoreOverview'
import {
  StoreEmpty,
  StoreFeed,
  StoreItemCell,
  StoreListFoot,
  StoreMoney,
  StorePanel,
  StorePerson,
  StoreSortHeader
} from './StorePanel'
import { ago, mana, personName, tRich } from './format'
import styles from './MyStore.module.css'

type Track = (event: string, props?: Record<string, unknown>) => void

/** Who is buying and what the resales of the creator's items paid them. */
export function StoreAudienceTiles({
  stats,
  collectors,
  royaltiesDelta,
  period,
  royaltiesOpen,
  onToggleRoyalties
}: {
  stats: StoreStats
  collectors: Collectors
  royaltiesDelta: Delta | null
  period: RangeKey
  royaltiesOpen: boolean
  onToggleRoyalties: () => void
}) {
  const royalties = stats.royalties
  return (
    <div className={styles.audienceTiles}>
      <StoreTile
        label={t('myStore.tileCollectors')}
        testId="store-tile-collectors"
        mark="👥"
        hint={t('myStore.collectorsHint')}
        value={<span data-testid="store-collectors">{collectors.total.toLocaleString('en-US')}</span>}
        foot={
          collectors.total === 0 ? (
            t('myStore.tileCollectorsNone')
          ) : (
            <>
              {stats.breakdownPartial ? <StoreEstimate /> : null}
              {collectors.topSharePct >= 50
                ? // Rounded down: one address taking 2,202 of 2,206 sales is not "100%" with four others there.
                  t('myStore.tileCollectorsConcentrated', { pct: Math.floor(collectors.topSharePct) })
                : t('myStore.tileCollectorsFoot', {
                    repeat: collectors.repeat,
                    pct: Math.round(collectors.repeatPct)
                  })}
            </>
          )
        }
      />
      {royalties ? (
        <StoreTile
          label={t('myStore.tileRoyalties')}
          testId="store-tile-royalties"
          mark="🤝"
          hint={t('myStore.royaltiesHint')}
          value={
            <span data-testid="store-royalties" className={styles.money}>
              {/* Exact once the server reports what each resale paid; an estimate from volume before. */}
              {royalties.paidWei != null ? null : <span className={styles.approx}>≈</span>}
              <StoreMana wei={royalties.paidWei ?? royaltyOf(royalties.volumeWei)} size={24} />
              <StoreTileUnit>{t('myStore.manaUnit')}</StoreTileUnit>
            </span>
          }
          foot={
            <>
              <StoreDelta delta={royaltiesDelta} period={period} />
              {hasDelta(royaltiesDelta) ? null : (
                <span>
                  {tRich(
                    'myStore.tileRoyaltiesFoot',
                    { count: royalties.resales, volume: mana(royalties.volumeWei) },
                    {
                      m: chunk => (
                        <>
                          <ShopManaMark network="polygon" size={12} />
                          {chunk}
                        </>
                      )
                    }
                  )}
                </span>
              )}
            </>
          }
          action={
            royalties.resales > 0 ? (
              <StoreTileAction
                onClick={onToggleRoyalties}
                expanded={royaltiesOpen}
                controls="store-royalties-panel"
                testId="store-royalties-open"
              >
                {t(royaltiesOpen ? 'myStore.royaltiesHide' : 'myStore.royaltiesShow')}
                <GeneralDownArrow
                  size={14}
                  aria-hidden
                  style={{ transform: royaltiesOpen ? 'rotate(180deg)' : undefined }}
                />
              </StoreTileAction>
            ) : null
          }
        />
      ) : null}
    </div>
  )
}

/** Each resale of the creator's items in the period and the royalty it paid, read only once opened. */
export function StoreRoyalties({
  read,
  failed,
  page,
  pages,
  onPage,
  itemsByKey,
  profiles,
  rateBook,
  itemHref,
  accountHref
}: {
  read: { data: RoyaltyRow[]; total: number; royaltiesWei: string } | undefined
  failed: boolean
  page: number
  pages: number
  onPage: (page: number) => void
  /** The catalogue by `<contract>-<itemId>`, so a row shows the item it moved, not just its ids. */
  itemsByKey: ReadonlyMap<string, { item: StoreItem; collection: string }>
  profiles: StoreProfiles | undefined
  rateBook: RateBook
  itemHref: (contractAddress: string, itemId: string) => string
  accountHref: (address: string) => string
}) {
  return (
    <StorePanel
      title={t('myStore.royaltiesTitle')}
      titleId="store-royalties-h"
      hint={t('myStore.royaltiesSub')}
      align="baseline"
      id="store-royalties-panel"
      testId="store-royalties-panel"
    >
      {!read ? (
        failed ? (
          <StoreEmpty testId="store-royalties-error">{t('myStore.royaltiesError')}</StoreEmpty>
        ) : (
          <StoreEmpty>{t('myStore.royaltiesLoading')}</StoreEmpty>
        )
      ) : read.total === 0 ? (
        <StoreEmpty testId="store-royalties-none">{t('myStore.royaltiesNone')}</StoreEmpty>
      ) : (
        <StoreFeed
          columns={[
            { key: 'item', width: '34%', head: t('myStore.colItem') },
            { key: 'date', width: '14%', head: t('myStore.colDate') },
            { key: 'buyer', width: '22%', head: t('myStore.colBuyer') },
            { key: 'resold', width: '15%', align: 'right', head: t('myStore.colResoldFor') },
            { key: 'royalty', width: '15%', align: 'right', head: t('myStore.colRoyalty') }
          ]}
        >
          {read.data.map(row => {
            const found = row.itemId === null ? undefined : itemsByKey.get(`${row.contractAddress.toLowerCase()}-${row.itemId}`)
            const buyer = profiles?.get(row.buyer.toLowerCase())
            const at = { timestamp: row.timestamp }
            return (
              <tr key={row.id} data-testid="store-royalty">
                <td>
                  <StoreItemCell
                    href={row.itemId ? itemHref(row.contractAddress, row.itemId) : undefined}
                    name={found?.item.name ?? t('myStore.unknownItem')}
                    thumbnail={found?.item.thumbnail}
                    backdrop={rarityMedia(found?.item.rarity)}
                    below={found ? <small>{found.collection}</small> : undefined}
                  />
                </td>
                <td data-dim>{ago(row.timestamp)}</td>
                <td>
                  <StorePerson
                    href={accountHref(row.buyer)}
                    name={personName(row.buyer, buyer?.name)}
                    face={buyer?.face ?? undefined}
                  />
                </td>
                <td data-money data-dim>
                  <StoreMoney>
                    <StoreAmount wei={weiOf(row.priceWei)} usd={usdOfSale({ ...at, price: row.priceWei }, rateBook)} />
                  </StoreMoney>
                </td>
                <td data-money data-testid="store-royalty-amount">
                  <StoreMoney>
                    <StoreAmount wei={weiOf(row.royaltyWei)} usd={usdOfSale({ ...at, price: row.royaltyWei }, rateBook)} />
                  </StoreMoney>
                </td>
              </tr>
            )
          })}
        </StoreFeed>
      )}
      {read && pages > 1 ? (
        <StoreListFoot
          name="royalties"
          page={Math.min(page, pages - 1)}
          pages={pages}
          onPage={onPage}
          summary={
            <>
              {t('myStore.royaltiesCount', { count: read.total })}
              {' · '}
              <StoreMana wei={weiOf(read.royaltiesWei)} size={12} />
            </>
          }
        />
      ) : null}
    </StorePanel>
  )
}

type BuyerColumn = 'items' | 'collections' | 'last' | 'spent'
const BUYERS_PER_PAGE = 5

/** Everyone who bought in the period, ranked by what they spent, five at a time. */
export function StoreBuyers({
  buyers,
  profiles,
  onShown,
  buyerUsd,
  accountHref,
  onTrack = () => {}
}: {
  buyers: Buyer[]
  /** Names and faces by lowercased address. */
  profiles: StoreProfiles | undefined
  /**
   * The addresses on screen, so the host reads only their profiles: a store with hundreds of customers would
   * otherwise ask for hundreds of profiles to draw a page of five rows.
   */
  onShown?: (addresses: string[]) => void
  buyerUsd: (buyer: Buyer) => number | null
  accountHref: (address: string) => string
  onTrack?: Track
}) {
  const [sort, setSort] = useState<ColumnSort<BuyerColumn> | null>(null)
  const [page, setPage] = useState(0)
  const sorted = useMemo(() => {
    if (!sort) return buyers
    const value = {
      items: (b: Buyer) => b.items,
      collections: (b: Buyer) => b.collections,
      last: (b: Buyer) => b.lastAt,
      spent: (b: Buyer) => b.spentWei
    }[sort.key]
    return sortRows(buyers, value, sort.dir)
  }, [buyers, sort])
  const pages = Math.max(1, Math.ceil(buyers.length / BUYERS_PER_PAGE))
  // Clamped on read: a shorter period can take forty buyers down to three.
  const shownPage = Math.min(page, pages - 1)
  const shown = sorted.slice(shownPage * BUYERS_PER_PAGE, (shownPage + 1) * BUYERS_PER_PAGE)
  const shownKey = shown.map(b => b.address.toLowerCase()).sort().join(',')
  useEffect(() => {
    onShown?.(shownKey ? shownKey.split(',') : [])
  }, [shownKey, onShown])
  const column = (key: BuyerColumn, label: string, first: SortDir, align?: 'right') => ({
    key,
    align,
    sort: sort?.key === key ? sort.dir : undefined,
    head: (
      <StoreSortHeader
        label={label}
        dir={sort?.key === key ? sort.dir : undefined}
        align={align}
        testId={`store-sort-buyers-${key}`}
        onSort={() => {
          const next = nextSort(sort, key, first)
          onTrack('Shop Sorted Store Table', { table: 'buyers', column: next.key, direction: next.dir })
          setSort(next)
          setPage(0)
        }}
      />
    )
  })
  return (
    <StorePanel title={t('myStore.buyers')} titleId="store-buyers-h" hint={t('myStore.buyersHint')} align="baseline">
      {buyers.length === 0 ? (
        <StoreEmpty testId="store-buyers-none">{t('myStore.noBuyers')}</StoreEmpty>
      ) : (
        <StoreFeed
          columns={[
            { key: 'buyer', width: '40%', head: t('myStore.colBuyer') },
            { ...column('items', t('myStore.colItems'), 'desc'), width: '16%' },
            { ...column('collections', t('myStore.colCollections'), 'desc'), width: '20%' },
            { ...column('last', t('myStore.colLast'), 'desc'), width: '12%' },
            { ...column('spent', t('myStore.colSpent'), 'desc', 'right'), width: '12%' }
          ]}
        >
          {shown.map(buyer => {
            const profile = profiles?.get(buyer.address.toLowerCase())
            return (
              <tr key={buyer.address} data-testid="store-buyer">
                <td>
                  <StorePerson
                    href={accountHref(buyer.address)}
                    name={personName(buyer.address, profile?.name)}
                    face={profile?.face ?? undefined}
                    testId="store-buyer-name"
                    onOpen={() => onTrack('Shop Clicked Store Action', { action: 'open_buyer', table: 'buyers' })}
                  />
                </td>
                {/* Distinct items and collections, not sales: nine copies of one item is a different customer. */}
                <td data-dim>{t('myStore.buyerItems', { count: buyer.items })}</td>
                <td data-dim>{t('myStore.buyerCollections', { count: buyer.collections })}</td>
                <td data-dim>{ago(buyer.lastAt)}</td>
                <td data-money>
                  <StoreMoney>
                    <StoreAmount wei={buyer.spentWei} usd={buyerUsd(buyer)} />
                  </StoreMoney>
                </td>
              </tr>
            )
          })}
        </StoreFeed>
      )}
      <StoreListFoot
        name="buyers"
        page={shownPage}
        pages={pages}
        onPage={next => {
          onTrack('Shop Paged Store Table', { table: 'buyers', page: next + 1 })
          setPage(next)
        }}
      />
    </StorePanel>
  )
}

const OWNER_COLUMNS: { key: TopOwnersSort; label: string; first: SortDir }[] = [
  { key: 'nfts', label: 'myStore.colOwned', first: 'desc' },
  { key: 'items', label: 'myStore.colItems', first: 'desc' },
  { key: 'collections', label: 'myStore.colCollections', first: 'desc' },
  { key: 'recent', label: 'myStore.colAcquired', first: 'desc' },
  { key: 'spent', label: 'myStore.colSpent', first: 'desc' }
]

/**
 * Who holds the creator's items today, however they got them, ranked and paged on the server. Without an answer
 * (a store too large to rank) it says so; hidden by the host while the read fails for any other reason.
 */
export function StoreOwners({
  owners,
  sort,
  onSort,
  page,
  onPage,
  profiles,
  accountHref,
  onReward,
  onTrack = () => {}
}: {
  owners: { data: TopOwner[]; total: number } | undefined
  sort: ColumnSort<TopOwnersSort>
  onSort: (sort: ColumnSort<TopOwnersSort>) => void
  page: number
  onPage: (page: number) => void
  profiles: StoreProfiles | undefined
  accountHref: (address: string) => string
  /** Offered when someone is signed in to issue copies as. */
  onReward?: () => void
  onTrack?: Track
}) {
  const pages = Math.max(1, Math.ceil((owners?.total ?? 0) / 5))
  return (
    <StorePanel
      title={t('myStore.owners')}
      titleId="store-owners-h"
      hint={t('myStore.ownersHint')}
      align="baseline"
      testId="store-owners-panel"
      actions={
        onReward && owners && owners.total > 0 ? (
          <Button size="sm" onClick={onReward} data-testid="store-reward-owners">
            <span aria-hidden>🎁</span>
            {t('myStore.rewardOwners')}
          </Button>
        ) : null
      }
    >
      {!owners ? (
        <StoreEmpty testId="store-owners-unavailable">{t('myStore.ownersUnavailable')}</StoreEmpty>
      ) : owners.total === 0 ? (
        <StoreEmpty testId="store-owners-none">{t('myStore.noOwners')}</StoreEmpty>
      ) : (
        <StoreFeed
          columns={[
            { key: 'owner', width: '30%', head: t('myStore.colOwner') },
            ...OWNER_COLUMNS.map((column, index) => ({
              key: column.key,
              width: ['10%', '14%', '16%', '14%', '16%'][index],
              align: column.key === 'spent' ? ('right' as const) : undefined,
              sort: sort.key === column.key ? sort.dir : undefined,
              head: (
                <StoreSortHeader
                  label={t(column.label)}
                  dir={sort.key === column.key ? sort.dir : undefined}
                  align={column.key === 'spent' ? 'right' : 'left'}
                  testId={`store-sort-owners-${column.key}`}
                  onSort={() => {
                    const next = nextSort(sort, column.key, column.first)
                    onTrack('Shop Sorted Store Table', { table: 'owners', column: next.key, direction: next.dir })
                    onSort(next)
                  }}
                />
              )
            }))
          ]}
        >
          {owners.data.map(owner => {
            const profile = profiles?.get(owner.address.toLowerCase())
            return (
              <tr key={owner.address} data-testid="store-owner">
                <td>
                  <StorePerson
                    href={accountHref(owner.address)}
                    name={personName(owner.address, profile?.name)}
                    face={profile?.face ?? undefined}
                    testId="store-owner-name"
                    onOpen={() => onTrack('Shop Clicked Store Action', { action: 'open_owner', table: 'owners' })}
                  />
                </td>
                <td data-testid="store-owner-nfts">{owner.nfts.toLocaleString('en-US')}</td>
                <td data-dim>{t('myStore.buyerItems', { count: owner.items })}</td>
                <td data-dim>{t('myStore.buyerCollections', { count: owner.collections })}</td>
                <td data-dim>{ago(owner.lastAcquiredAt)}</td>
                <td data-money>
                  <StoreMoney>
                    <StoreMana wei={weiOf(owner.spentWei)} />
                  </StoreMoney>
                </td>
              </tr>
            )
          })}
        </StoreFeed>
      )}
      {owners && pages > 1 ? (
        <StoreListFoot
          name="owners"
          page={page}
          pages={pages}
          onPage={next => {
            onTrack('Shop Paged Store Table', { table: 'owners', page: next + 1 })
            onPage(next)
          }}
          summary={t('myStore.ownersCount', { count: owners.total })}
        />
      ) : null}
    </StorePanel>
  )
}
