// from: shop@71433483:app/src/components/SuggestedForYouRow/SuggestedForYouRow.tsx (ReasonNote, REASON_ICONS) and
// SuggestedForYouRow.styles.ts (ReasonIcon, ReasonText), app/src/assets/suggested/*.svg, app/src/assets/icons/eye.svg.
// A suggested card's note: why the card is in the rail, its category's icon and copy.
import { t } from '../../../shop/discovery/intl'
import creatorIcon from './assets/suggested/creator.svg'
import favoritesIcon from './assets/suggested/favorites.svg'
import ownedIcon from './assets/suggested/owned.svg'
import styles from './ShopSuggestedReason.module.css'

export type ShopSuggestedReasonCategory = 'owned' | 'favorites' | 'creator' | 'activity'

const ICONS: Record<Exclude<ShopSuggestedReasonCategory, 'activity'>, string> = {
  owned: ownedIcon,
  favorites: favoritesIcon,
  creator: creatorIcon
}

/** The eye the activity reason draws, in the text's colour. */
function Eye() {
  return (
    <svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
      <path
        fill="currentColor"
        d="M12 4.5C7 4.5 2.73 7.61 1 12c1.73 4.39 6 7.5 11 7.5s9.27-3.11 11-7.5c-1.73-4.39-6-7.5-11-7.5Zm0 12.5c-2.76 0-5-2.24-5-5s2.24-5 5-5 5 2.24 5 5-2.24 5-5 5Zm0-8c-1.66 0-3 1.34-3 3s1.34 3 3 3 3-1.34 3-3-1.34-3-3-3Z"
      />
    </svg>
  )
}

/** The card's note for a suggestion: its category's icon and copy ("Based on your activity"). */
export function ShopSuggestedReason({ category }: { category: ShopSuggestedReasonCategory }) {
  const text = t(`overview.suggested.reason.${category}`)
  return (
    <>
      <span className={styles.icon} data-category={category} aria-hidden="true">
        {category === 'activity' ? <Eye /> : <img src={ICONS[category]} alt="" />}
      </span>
      <span className={styles.text} data-testid="suggested-reason" data-kind={category} title={text}>
        {text}
      </span>
    </>
  )
}
