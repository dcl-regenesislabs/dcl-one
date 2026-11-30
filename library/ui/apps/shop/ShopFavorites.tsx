// from: shop@2d3bf62:app/src/pages/MyFavorites.tsx, app/src/pages/MyFavorites.styles.ts,
//       app/src/components/EmptyState/EmptyState.tsx (favorites-empty.svg vendored from app/src/assets/empty);
//       marketplace@3bf3662f:webapp/src/components/ListsPage (the signed-in "My lists" tab, which upstream Shop lacks)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import type { MouseEventHandler, ReactNode } from 'react'
import { Button } from '../../components/Button/Button'
import { EmptyState } from '../../components/EmptyState/EmptyState'
import { Tabs } from '../../components/Tabs/Tabs'
import { TabsBar } from '../../components/TabsBar/TabsBar'
import { ShopSkeletonCards } from './ShopLoading'
import { ShopLoadMore } from './ShopLoadMore'
import styles from './ShopFavorites.module.css'
import emptyIllustration from './assets/favorites-empty.svg?url'

export type ShopFavoritesTab = 'saved' | 'lists'
export function ShopFavoritesView({
  tab,
  onTabChange,
  children
}: {
  tab: ShopFavoritesTab
  onTabChange?: (tab: ShopFavoritesTab) => void
  children: ReactNode
}) {
  return (
    <section className={styles.root} data-testid="favorites-page">
      {onTabChange && (
        <div className={styles.head}>
          <h1 className={styles.title}>My Favorites</h1>
          <TabsBar label="Favorites" variant="pill" className={styles.tabs}>
            <Tabs
              label="Saved items"
              variant="pill"
              selected={tab === 'saved'}
              id="shop-favorites-saved"
              aria-controls="shop-favorites-panel"
              onClick={() => onTabChange('saved')}
            />
            <Tabs
              label="My lists"
              variant="pill"
              selected={tab === 'lists'}
              id="shop-favorites-lists"
              aria-controls="shop-favorites-panel"
              onClick={() => onTabChange('lists')}
            />
          </TabsBar>
        </div>
      )}
      {onTabChange ? (
        <div role="tabpanel" id="shop-favorites-panel" aria-labelledby={'shop-favorites-' + tab}>
          {children}
        </div>
      ) : (
        children
      )}
    </section>
  )
}
export function ShopSavedItems({
  count,
  loading,
  hasTabs,
  updateFailed,
  hasMore,
  onLoadMore,
  exploreHref,
  onExplore,
  children,
  picker,
  suggestions
}: {
  count: number
  loading: boolean
  hasTabs: boolean
  updateFailed: boolean
  hasMore: boolean
  onLoadMore: () => void
  exploreHref: string
  onExplore: MouseEventHandler<HTMLAnchorElement>
  children: ReactNode
  picker: ReactNode
  suggestions: ReactNode
}) {
  if (!loading && count === 0)
    return (
      <div className={styles.emptywrap}>
        <EmptyState
          appearance="shop"
          variant="card"
          titleAs="h2"
          data-testid="shop-empty"
          icon={<img src={emptyIllustration} alt="" />}
          title="Nothing here... yet!"
          subtitle="Start exploring and save the items you love to keep them close for later."
          actions={
            <Button href={exploreHref} onClick={onExplore} variant="secondary" size="md">
              Start exploring
            </Button>
          }
        />
        <div className={styles.suggested}>{suggestions}</div>
      </div>
    )
  return (
    <>
      {!hasTabs && (
        <div className={styles.head}>
          <h1 className={styles.title}>My Favorites</h1>
          {!loading && (
            <span className={styles.count}>
              {count} {count === 1 ? 'item' : 'items'}
            </span>
          )}
        </div>
      )}
      {updateFailed && (
        <p className={styles.note} role="alert">
          Couldn't update favorites. Please try again.
        </p>
      )}
      {picker}
      <div className={styles.grid} data-testid={loading ? 'favorites-loading' : undefined}>
        {loading ? <ShopSkeletonCards count={8} /> : children}
      </div>
      <ShopLoadMore hasNextPage={hasMore} isFetching={false} onLoadMore={onLoadMore} />
      {!loading && <div className={styles.suggested}>{suggestions}</div>}
    </>
  )
}
export function ShopFavoriteLists({
  creating,
  onCreate,
  editor,
  loading,
  error,
  rows
}: {
  creating: boolean
  onCreate: () => void
  editor: ReactNode
  loading: boolean
  error: ReactNode
  rows: readonly {
    id: string
    link: ReactNode
    description?: string | null
    isPrivate: boolean
    itemsCount: number
  }[]
}) {
  return (
    <div className={styles.lists} aria-label="Lists">
      <div>
        <Button size="sm" disabled={creating} onClick={onCreate}>
          Create a list
        </Button>
      </div>
      {editor}
      {loading ? (
        <div className={styles.grid} aria-busy>
          <ShopSkeletonCards count={4} />
        </div>
      ) : (
        (error ??
        (rows.length === 0 ? (
          <EmptyState
            appearance="shop"
            variant="card"
            titleAs="h2"
            data-testid="shop-empty"
            icon={<img src={emptyIllustration} alt="" />}
            title="No lists yet"
            subtitle="Group items into lists; keep them private or share them with a link."
          />
        ) : (
          rows.map((row) => (
            <div key={row.id} className={styles.listrow} data-testid="shop-list-row">
              <div className={styles.listmain}>
                {row.link}
                <span className={styles.sub}>{row.description || 'No description'}</span>
              </div>
              <span className={styles.badge}>{row.isPrivate ? 'Private' : 'Shared'}</span>
              <span className={styles.sub}>
                {row.itemsCount} {row.itemsCount === 1 ? 'item' : 'items'}
              </span>
            </div>
          ))
        )))
      )}
    </div>
  )
}
