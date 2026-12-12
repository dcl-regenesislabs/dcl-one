import type { ReactNode } from 'react'

import { Spinner } from '../../components/Spinner/Spinner'
import { GeneralMana } from '../../foundations/icons/general'
import styles from './ShopManaNotice.module.css'

/** The `processing` notice's words (Figma 3846:35391): the order is on its way. */
export const SHOP_MANA_ON_ITS_WAY = {
  lead: 'Your MANA is on its way.',
  rest: "We'll notify you once it's available."
} as const

export type ShopManaNoticeProps = {
  processing: boolean
  lead: string
  rest: string
  action: ReactNode
  live?: boolean
  className?: string
}

/**
 * Figma `mana-notice` (Design System | Web 3742:474): a MANA line above a page's results, with one action. `default`
 * shows the MANA mark; `processing` shows the spinner while an order is on its way. With `live`, a change of its words
 * is announced: the paragraph stays the same element, so only the words change inside a region already present.
 */
export function ShopManaNotice({ processing, lead, rest, action, live = false, className }: ShopManaNoticeProps) {
  return (
    <div className={[styles.root, className].filter(Boolean).join(' ')} role="note">
      <span className={styles.chip} aria-hidden="true">
        {processing ? <Spinner variant="light" size={16} /> : <GeneralMana size={16} />}
      </span>
      <p className={styles.text} aria-live={live ? 'polite' : undefined}>
        <strong>{lead}</strong> {rest}
      </p>
      {action}
    </div>
  )
}

/** The class the notice's action takes: its width on a phone. */
export const shopManaNoticeActionClass = styles.action
