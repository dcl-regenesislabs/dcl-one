import type { CSSProperties, ReactNode } from 'react'
import { CardImage } from '../CardImage/CardImage'
import type { RarityTagRarity } from '../RarityTag/RarityTag'
import styles from './ItemThumb.module.css'

export type ItemThumbProps = {
  /** The real item image, contained and centred. A missing or failing image shows the shared image icon. */
  image?: string | null
  /** Its rarity: that rarity's glows and shine. Base, or none, is the gray glow. */
  rarity?: RarityTagRarity
  /** Width and height in px (default 56, Figma's size=small). The radius, the glows and the 1px shine keep their look. */
  size?: number
  /** The image's text alternative. Empty by default: the thumbnail sits beside the item's name. */
  alt?: string
  className?: string
  /**
   * Figma item-card's category flap: the rarity's 45px corner with this decorative glyph (16px), e.g. the wearable
   * category's. None by default.
   */
  categoryIcon?: ReactNode
}

/**
 * The image of Figma's item-card with its rarity glow, at any size and without the card's badges: a search row's
 * thumbnail (ResultsAssetEntry, 56px) or the product page's collection picture (32px). With `categoryIcon` it also
 * draws the card's category flap.
 */
export function ItemThumb({ image, rarity, size = 56, alt = '', className, categoryIcon }: ItemThumbProps) {
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-rarity={rarity}
      style={size === 56 ? undefined : ({ '--item-thumb-size': `${size}px` } as CSSProperties)}
    >
      <CardImage src={image} alt={alt} fit="contain" className={styles.image} />
      {categoryIcon != null ? (
        <span className={styles.flap} aria-hidden="true" data-testid="item-thumb-flap">
          <FlapGlyph />
          <span className={styles.flapIcon}>{categoryIcon}</span>
        </span>
      ) : null}
    </span>
  )
}

/**
 * The rarity's corner (its diagonal rounded at both ends) and its 20% shadow along that edge: ShopCard's corner, which
 * ShopCard drops for this one once it composes ItemThumb.
 */
function FlapGlyph() {
  return (
    <svg className={styles.flapShape} viewBox="0 0 45.283 45.1207" focusable="false">
      <path
        className={styles.flapSolid}
        d="M45.283 0C42.3351 0 39.5085 1.16715 37.428 3.24349L3.23252 37.3411C1.16235 39.4071 0 42.2045 0 45.1207V0C0 0 35.1599 0 45.283 0Z"
      />
      <path
        className={styles.flapShadow}
        d="M0 36.3979V44.4899C0.0196031 41.6005 1.17997 38.8328 3.23252 36.7844L29.7931 10.2773C29.8292 10.2412 29.8655 10.2055 29.9021 10.17L0 36.3979Z"
      />
    </svg>
  )
}
