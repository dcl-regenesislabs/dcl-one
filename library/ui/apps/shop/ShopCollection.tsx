// from: shop@2d3bf62:app/src/components/CollectionHero/CollectionHero.tsx;
//       shop@94584a5c:app/src/components/CollectionCreatorCard/CollectionCreatorCard.tsx, app/src/components/CreatorBadge/CreatorBadge.tsx

import type { ShopCardLinkComponent } from '../../components/ShopCard/ShopCard'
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

export function ShopCreatorBadge({
  name,
  picture,
  href,
  linkComponent
}: {
  name: string
  picture?: string | null
  href?: string
  linkComponent?: ShopCardLinkComponent
}) {
  const Anchor = linkComponent ?? 'a'
  const body = (
    <>
      <span className={styles.avatar} data-creator-avatar>
        {picture ? <img src={picture} alt="" /> : null}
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
