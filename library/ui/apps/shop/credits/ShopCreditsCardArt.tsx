// A Credits pack's thumbnail as the design system's item-card draws it at its regular size (Figma item-card,
// rarity=credits): the pack's picture on Brand/Melon under a Brand/Yellow glow from the top left and a Brand/Orange one
// from the bottom right, the Brand/Orange corner flap with the Credits mark, and the 2.5px Brand/Yellow frame over all
// of it. It fills its box, which the caller sizes (the purchase dialog's Credits added step: 120px). Decorative: the
// text beside it says what was bought.

import { useState } from 'react'
import flap from '../assets/credits/card-flap.svg'
import styles from './ShopCreditsCardArt.module.css'

export function ShopCreditsCardArt({ image }: { image?: string }) {
  // The picture that failed to load: another one is tried again.
  const [failed, setFailed] = useState<string | null>(null)
  return (
    <span className={styles.art} aria-hidden="true" data-testid="credits-card-art">
      {image && failed !== image ? <img className={styles.image} src={image} alt="" onError={() => setFailed(image)} /> : null}
      <img className={styles.flap} src={flap} alt="" />
      <span className={styles.frame} />
    </span>
  )
}
