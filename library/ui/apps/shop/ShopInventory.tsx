import { useState, type MouseEventHandler, type ReactNode } from 'react'
import { Button } from '../../components/Button/Button'
import { EmptyState } from '../../components/EmptyState/EmptyState'
import { SearchBar } from '../../components/SearchBar/SearchBar'
import { Tabs } from '../../components/Tabs/Tabs'
import { TabsBar } from '../../components/TabsBar/TabsBar'
import { CheckboxLabel } from '../../components/CheckboxLabel/CheckboxLabel'
import { GeneralSearch } from '../../foundations/icons/general'
import type { FilterStatus } from '../../../shop/discovery/lib/urlFilters'
import { RARITIES } from '../../../shop/discovery/lib/rarity'
import { ShopStatusFilter } from './ShopCatalogueFilters'
import { ShopFilterSection, ShopRarityFilter } from './ShopCategoryFilter'
import { ShopSkeletonCards } from './ShopLoading'
import styles from './ShopMyItemsView.module.css'

/** The owned grid while it loads: the catalogue's skeleton cards in the same grid, announced by `label`. */
export function ShopInventorySkeleton({ label, count = 10 }: { label: string; count?: number }) {
  return (
    <div className={styles.grid} role="status" aria-label={label} data-testid="grid-loading">
      <ShopSkeletonCards count={count} />
    </div>
  )
}

export function ShopInventoryGrid({
  empty,
  emptyArt,
  names,
  filtered,
  onClear,
  itemsHref,
  openItems,
  children,
  hasMore,
  loadingMore,
  onLoadMore
}: {
  empty: boolean
  emptyArt: string
  names: boolean
  filtered: boolean
  onClear: () => void
  itemsHref: string
  openItems: MouseEventHandler<HTMLAnchorElement>
  children: ReactNode
  hasMore: boolean
  loadingMore: boolean
  onLoadMore: () => void
}) {
  if (empty) {
    let title = 'Nothing here... yet!'
    let subtitle = 'Explore the Shop and find something awesome to make it yours.'
    let action: ReactNode = (
      <Button href={itemsHref} onClick={openItems} variant="secondary" size="md">
        Explore Shop
      </Button>
    )
    if (filtered) {
      title = 'Nothing matches these filters'
      subtitle = 'Try other filters, or clear them to see everything you own.'
      action = (
        <Button variant="secondary" size="md" onClick={onClear}>
          Clear all
        </Button>
      )
    } else if (names) {
      title = 'No NAMEs yet'
      subtitle =
        'Claim a unique NAME to stand out in Decentraland — it’ll appear here once it’s yours.'
      action = null
    }
    return (
      <EmptyState
        appearance="shop"
        variant="card"
        titleAs="h2"
        data-testid="owned-empty"
        icon={<img src={emptyArt} alt="" />}
        title={title}
        subtitle={subtitle}
        actions={action}
      />
    )
  }
  return (
    <>
      <div className={styles.grid} data-testid="grid" aria-busy={loadingMore || undefined}>
        {children}
        {loadingMore ? <ShopSkeletonCards count={5} /> : null}
      </div>
      {hasMore && (
        <div className={styles.more}>
          <Button size="md" variant="secondary" disabled={loadingMore} onClick={onLoadMore}>
            {loadingMore ? 'Loading…' : 'Load more'}
          </Button>
        </div>
      )}
    </>
  )
}

export function ShopInventorySearch({
  value,
  onChange
}: {
  value: string
  onChange: (value: string) => void
}) {
  return (
    <SearchBar
      role="searchbox"
      label="Search your items"
      placeholder="Search your items"
      value={value}
      onValueChange={onChange}
      onClear={() => onChange('')}
      leading={<GeneralSearch size={20} />}
      inputClassName={styles.searchInput}
    />
  )
}

/** My Items' Rarity (for wearables and emotes) and Status: shop-filters' filter-rarity and filter-status, each with its divider. */
export function ShopInventoryFilters({
  rarities,
  showRarity,
  onRarity,
  status,
  onStatus,
  statusLabel
}: {
  rarities: readonly string[]
  showRarity: boolean
  onRarity: (rarity: string) => void
  status: FilterStatus
  onStatus: (status: FilterStatus) => void
  statusLabel: string
}) {
  const [rarityOpen, setRarityOpen] = useState(false)
  const [statusOpen, setStatusOpen] = useState(true)
  return (
    <>
      {showRarity && (
        <ShopFilterSection
          variant="filterSection"
          divider
          title="Rarity"
          open={rarityOpen}
          onToggle={() => setRarityOpen(!rarityOpen)}
          summary={RARITIES.filter((r) => rarities.includes(r)).join(', ')}
        >
          <ShopRarityFilter rarities={[...rarities]} onToggle={onRarity} />
        </ShopFilterSection>
      )}
      <ShopFilterSection
        variant="filterSection"
        divider
        title="Status"
        open={statusOpen}
        onToggle={() => setStatusOpen(!statusOpen)}
        summary={status === 'all' ? '' : statusLabel}
      >
        <ShopStatusFilter status={status} onChange={onStatus} />
      </ShopFilterSection>
    </>
  )
}

export function ShopInventoryBids({
  tab,
  onTab,
  archived,
  onArchived,
  missingBid,
  children
}: {
  tab: 'received' | 'made'
  onTab: (tab: 'received' | 'made') => void
  archived: boolean
  onArchived: (v: boolean) => void
  missingBid: boolean
  children: ReactNode
}) {
  return (
    <section aria-label="Bids" className={styles.bids}>
      <div className={styles.bidControls}>
        <TabsBar label="Bids" variant="pill">
          {(['received', 'made'] as const).map((key) => (
            <Tabs
              id={'shop-bids-' + key}
              key={key}
              label={key === 'received' ? 'Received' : 'Made'}
              variant="pill"
              selected={tab === key}
              aria-controls="shop-bid-results"
              onClick={() => onTab(key)}
            />
          ))}
        </TabsBar>
        {tab === 'received' && (
          <CheckboxLabel label="Show archived" checked={archived} onCheckedChange={onArchived} />
        )}
      </div>
      <p className={styles.bidHint}>
        Bids are paid in MANA. Accepting one sends your item to the bidder and the MANA to you.
      </p>
      {missingBid && (
        <p role="status" data-testid="shop-bid-from-link">
          The bid from your link is no longer open.
        </p>
      )}
      <div role="tabpanel" id="shop-bid-results" aria-labelledby={'shop-bids-' + tab}>
        {children}
      </div>
    </section>
  )
}
