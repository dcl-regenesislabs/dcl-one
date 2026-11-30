// from: shop@2d3bf62:app/src/components/CollectionHero/CollectionHero.tsx;
//       shop@94584a5c:app/src/components/CollectionCreatorCard/CollectionCreatorCard.tsx, app/src/components/CreatorBadge/CreatorBadge.tsx

import { useState } from 'react'
import { Skeleton } from '../../components/Skeleton/Skeleton'
import { t } from '../../../shop/discovery/intl'
import { rarityMedia } from '../../../shop/discovery/lib/rarity'
import { ShopCard, type ShopCardLinkComponent } from '../../components/ShopCard/ShopCard'
import styles from './ShopCollection.module.css'

export function ShopCollectionHero({ name, cover }: { name: string; cover?: string | null }) {
  return (
    <section className={styles.hero} data-testid="collection-hero" aria-label={name}>
      <div
        className={styles.cover}
        style={cover ? { backgroundImage: `url("${cover}")` } : undefined}
        aria-hidden
      />
      <h1 className={styles.title} data-testid="collection-hero-title">
        {name}
      </h1>
    </section>
  )
}

type CreatorBadgeProps = {
  name: string
  fallback?: { initial: string; color: string }
  picture?: string | null
  href?: string
  linkComponent?: ShopCardLinkComponent
}

type CollectionMosaicItem = { id: string; rarity?: string | null; thumbnail?: string | null }

export function ShopCreatorBadge({
  name,
  picture,
  href,
  linkComponent,
  fallback
}: CreatorBadgeProps) {
  const Anchor = linkComponent ?? 'a'
  const [failedPicture, setFailedPicture] = useState<string | null>(null)
  const showPicture = picture && picture !== failedPicture
  const body = (
    <>
      <span
        className={styles.avatar}
        data-creator-avatar
        style={fallback && !showPicture ? { backgroundColor: fallback.color } : undefined}
      >
        {showPicture ? (
          <img src={picture} alt="" onError={() => setFailedPicture(picture)} />
        ) : (
          fallback?.initial
        )}
      </span>
      <span className={styles.name} data-creator-name>
        {name}
      </span>
    </>
  )
  return href ? (
    <Anchor className={styles.badge} href={href} data-creator-badge data-testid="creator-badge">
      {body}
    </Anchor>
  ) : (
    <span className={styles.badge} data-creator-badge data-testid="creator-badge">
      {body}
    </span>
  )
}
export function ShopCollectionMosaic({
  items,
  className
}: {
  items: readonly CollectionMosaicItem[]
  className?: string
}) {
  const cells = items.slice(0, 4)
  return (
    <span
      className={[styles.mosaic, className].filter(Boolean).join(' ')}
      data-count={cells.length}
      aria-hidden
    >
      {cells.map((item) => (
        <span
          key={item.id}
          className={styles.cell}
          data-testid="coll-thumb-cell"
          style={{ backgroundImage: rarityMedia(item.rarity) }}
        >
          {item.thumbnail ? <img src={item.thumbnail} alt="" loading="lazy" /> : null}
        </span>
      ))}
    </span>
  )
}

type CollectionCardProps = {
  name: string
  href: string
  linkComponent?: ShopCardLinkComponent
  cover?: string
  items: readonly CollectionMosaicItem[]
  count?: number
  creator?: Omit<CreatorBadgeProps, 'linkComponent'>
}
export function ShopCollectionCard({
  name,
  href,
  linkComponent,
  cover,
  items,
  count,
  creator
}: CollectionCardProps) {
  const Anchor = linkComponent ?? 'a'
  return (
    <ShopCard
      variant="catalogue"
      name={name}
      href={href}
      linkComponent={linkComponent}
      headingLevel={3}
      aria-label={name + ': ' + t('collectionCard.viewCollection')}
      data-testid="collection-card"
      artwork={
        cover ? (
          <img className={styles.collectionImage} src={cover} alt="" loading="lazy" />
        ) : items.length ? (
          <ShopCollectionMosaic items={items} />
        ) : undefined
      }
      subtitle={creator && <ShopCreatorBadge {...creator} linkComponent={linkComponent} />}
      price={
        <span aria-busy={count == null || undefined} data-testid="coll-card-count">
          {count == null ? (
            <Skeleton className={styles.countSkeleton} tone="overlay" />
          ) : (
            t('collectionCard.itemCount', { count })
          )}
        </span>
      }
      actions={
        <Anchor
          className={styles.view}
          href={href}
          data-testid="coll-card-view"
          tabIndex={-1}
          aria-hidden="true"
        >
          {t('collectionCard.viewCollection')}
        </Anchor>
      }
    />
  )
}
