// from: shop@2d3bf62:app/src/components/CollectionHero/CollectionHero.tsx;
//       shop@94584a5c:app/src/components/CollectionCreatorCard/CollectionCreatorCard.tsx, app/src/components/CreatorBadge/CreatorBadge.tsx

import { useState, type ReactNode } from 'react'
import { imageSource } from '../../link.helpers'
import { Skeleton } from '../../components/Skeleton/Skeleton'
import { t } from '../../../shop/discovery/intl'
import { rarityMedia } from '../../../shop/discovery/lib/rarity'
import { ShopCard, type ShopCardLinkComponent } from '../../components/ShopCard/ShopCard'
import styles from './ShopCollection.module.css'
import detail from './ShopDetailBadges.module.css'

export function ShopCollectionHero({ name, cover }: { name: string; cover?: string | null }) {
  const source = imageSource(cover)
  return (
    <section className={styles.hero} data-testid="collection-hero" aria-label={name}>
      <div className={styles.cover} aria-hidden>
        {source && <img src={source} alt="" />}
      </div>
      <h1 className={styles.title} data-testid="collection-hero-title">
        {name}
      </h1>
    </section>
  )
}

type CreatorBadgeProps = {
  size?: 'md' | 'sm' | 'card'
  className?: string
  accessibleLabel?: string
  prefix?: string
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
  fallback,
  size,
  className,
  prefix,
  accessibleLabel
}: CreatorBadgeProps) {
  const Anchor = linkComponent ?? 'a'
  const [failedPicture, setFailedPicture] = useState<string | null>(null)
  const source = imageSource(picture)
  const showPicture = source && source !== failedPicture
  const avatarClass = size ? detail.ava : styles.avatar
  const rootClass = [size ? detail.root : styles.badge, className].filter(Boolean).join(' ')
  const body = (
    <>
      {showPicture ? (
        <img
          className={avatarClass}
          src={source}
          alt=""
          loading="lazy"
          data-creator-avatar
          data-testid={size ? 'creator-ava' : undefined}
          onError={() => setFailedPicture(source)}
        />
      ) : (
        <span
          className={avatarClass}
          data-creator-avatar
          data-letter={fallback ? true : undefined}
          data-testid={size ? 'creator-ava-letter' : undefined}
          style={fallback ? { backgroundColor: fallback.color } : undefined}
          aria-hidden
        >
          {fallback?.initial}
        </span>
      )}
      <span
        className={size ? detail.name : styles.name}
        data-creator-name
        data-testid={size ? 'creator-name' : undefined}
      >
        {prefix}
        {size ? (
          <span
            className={detail.display}
            data-testid="creator-display"
            aria-hidden={accessibleLabel ? true : undefined}
          >
            {name}
          </span>
        ) : (
          name
        )}
        {accessibleLabel && <span className={detail.srOnly}>{accessibleLabel}</span>}
      </span>
    </>
  )
  const attrs = {
    className: rootClass,
    'data-size': size,
    'data-creator-badge': true,
    'data-testid': size ? 'creator' : 'creator-badge'
  }
  return href ? (
    <Anchor {...attrs} href={href}>
      {body}
    </Anchor>
  ) : (
    <span {...attrs}>{body}</span>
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

export function ShopCollectionBadge({
  href,
  linkComponent: Anchor,
  name,
  thumbnails,
  label
}: {
  href: string
  linkComponent: ShopCardLinkComponent
  name?: string
  thumbnails?: string[]
  label?: (name: ReactNode) => ReactNode
}) {
  if (!name) return null
  const thumbs = (thumbnails ?? []).filter(Boolean).slice(0, 4)
  const row1 = thumbs.slice(0, 2)
  const row2 = thumbs.slice(2, 4)
  const display = (
    <span className={detail.display} data-testid="creator-display">
      {name.charAt(0).toUpperCase() + name.slice(1)}
    </span>
  )
  return (
    <Anchor className={detail.root} href={href} data-testid="creator" data-kind="collection">
      {thumbs.length > 0 ? (
        <span className={`${detail.ava} ${detail.collage}`} data-testid="creator-ava" aria-hidden>
          <span className={detail.row} data-full={row2.length === 0 || undefined}>
            {row1.map((src, i) => (
              <img key={i} src={src} alt="" />
            ))}
          </span>
          {row2.length > 0 ? (
            <span className={detail.row}>
              {row2.map((src, i) => (
                <img key={i} src={src} alt="" />
              ))}
            </span>
          ) : null}
        </span>
      ) : null}
      <span className={detail.name} data-testid="creator-name">
        {label ? label(display) : display}
      </span>
    </Anchor>
  )
}
