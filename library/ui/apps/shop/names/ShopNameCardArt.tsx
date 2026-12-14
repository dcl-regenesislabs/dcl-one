// A NAME's thumbnail in the web Shop's shop-card (DCL-ONE Figma shop-card, NAMEs): the NAMEs mark, the NAME and
// "DCL.ETH" on the NAME purple under a cool glow from the top left and a warm one from the bottom right, the corner
// flap with the verified badge, and the frame's metallic shine. `ShopCard` takes it as `artwork`; it covers the
// card's own rarity glow, flap and shine, which a NAME doesn't have. `size="regular"` is the item-card's regular size,
// as a cart-item or a purchase draws it: the smaller text and the regular flap, which grows with the card.

import namesMark from '../assets/names/web/card-names-logo.svg'
import flap from '../assets/names/web/card-flap.svg'
import flapShadow from '../assets/names/web/card-flap-shadow.svg'
import flapRegular from '../assets/names/web/card-flap-regular.svg'
import verifiedOutline from '../assets/names/web/card-verified-outline.svg'
import styles from './ShopNameCardArt.module.css'

export type ShopNameCardArtSize = 'large' | 'regular'

export function ShopNameCardArt({ name, size = 'large' }: { name: string; size?: ShopNameCardArtSize }) {
  return (
    <span
      className={styles.art}
      aria-hidden="true"
      data-testid="name-card-art"
      data-size={size === 'regular' ? 'regular' : undefined}
    >
      <span className={styles.content}>
        <img src={namesMark} alt="" width={24} height={24} />
        <span className={styles.name}>{name}</span>
        <span className={styles.domain}>DCL.ETH</span>
      </span>
      {size === 'regular' ? (
        <img className={styles.flapRegular} src={flapRegular} alt="" />
      ) : (
        <>
          <img className={styles.flapSolid} src={flap} alt="" />
          <img className={styles.badge} src={verifiedOutline} alt="" />
          <img className={styles.flapShadow} src={flapShadow} alt="" />
        </>
      )}
      <span className={styles.shine} />
    </span>
  )
}
