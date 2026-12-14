// ShopNameCard — a NAME's tile in the Shop's RESALE NAME grid: the design system's shop card in its NAMEs
// variant. Its art is drawn, not a picture: the NAME's mark, "Name" and "DCL.ETH" on Brand/Purple under a
// warm and a cool glow, with the corner flap holding the claimed badge. Below it, the NAME, "Decentraland
// Name" and its price. Hovered or focused it takes the shop card's ring; clicking it is the page's to say. Selected, it
// keeps the ring. Disabled (a page's card still on screen while the next one loads), it takes no press and no ring.

import type { ShopCardLinkComponent } from '@dcl/one-ui'
import nameIcon from '../assets/names/card/name-icon.svg'
import glowWarm from '../assets/names/card/glow-warm.svg'
import glowCool from '../assets/names/card/glow-cool.svg'
import flap from '../assets/names/card/flap.svg'
import flapShadow from '../assets/names/card/flap-shadow.svg'
import verifiedOutline from '../assets/names/card/verified-outline.svg'
import styles from './ShopNameCard.module.css'

export interface ShopNameCardProps {
  /** The NAME, without `.dcl.eth`. */
  name: string
  networkLabel?: string
  href?: string
  linkLabel?: string
  linkComponent?: ShopCardLinkComponent
  /** Its price line (a resale's MANA). */
  price?: React.ReactNode
  /** Without it the tile isn't clickable. */
  onSelect?: () => void
  /** The tile the player picked: it keeps its ring. */
  selected?: boolean
  /** It can't be picked now: its button is disabled, and it shows no ring. */
  disabled?: boolean
}

export function ShopNameCard({
  name,
  networkLabel,
  price,
  onSelect,
  selected = false,
  disabled = false,
  href,
  linkLabel,
  linkComponent
}: ShopNameCardProps): React.JSX.Element {
  const Anchor = linkComponent ?? 'a'
  return (
    <div className={styles.card} data-selected={selected || undefined} data-disabled={disabled || undefined}>
      {href ? (
        <Anchor className={styles.hit} href={href} aria-label={linkLabel ?? `${name}.dcl.eth`} />
      ) : (
        onSelect != null && (
          <button
            type="button"
            className={styles.hit}
            aria-label={`${name}.dcl.eth`}
            aria-pressed={selected}
            disabled={disabled}
            onClick={onSelect}
          />
        )
      )}
      {/* The design's layer order: the shine border and the mark under the glows, the words over them. */}
      <span className={styles.art} aria-hidden="true">
        <span className={styles.shine} />
        <img className={styles.mark} src={nameIcon} alt="" />
        <img className={styles.glowWarm} src={glowWarm} alt="" />
        <img className={styles.glowCool} src={glowCool} alt="" />
        <span className={styles.label}>Name</span>
        <span className={styles.domain}>DCL.ETH</span>
        <img className={styles.flap} src={flap} alt="" />
        <img className={styles.flapShadow} src={flapShadow} alt="" />
        <img className={styles.badge} src={verifiedOutline} alt="" />
      </span>
      <span className={styles.info}>
        <span className={styles.name} title={name}>
          {name}
        </span>
        <span className={styles.kind}>
          Decentraland Name{networkLabel ? ` · ${networkLabel}` : ''}
        </span>
        {price != null && <span className={styles.price}>{price}</span>}
      </span>
    </div>
  )
}
