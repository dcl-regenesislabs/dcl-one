import type { HTMLAttributes, ReactNode } from 'react'
import styles from './CartItem.module.css'

export type CartItemCreator = {
  name: ReactNode
  /** A 20px picture before the name, such as a ProfilePic. Decorative: the name says who it is. */
  avatar?: ReactNode
}

export type CartItemProps = Omit<HTMLAttributes<HTMLDivElement>, 'title'> & {
  /** The item-card: the thumbnail at the row's start, 137px wide and as tall as the row. */
  art: ReactNode
  /** The item's name, on one line. */
  title: ReactNode
  creator?: CartItemCreator
  /** The price at the bottom's start, such as a Credits or MANA amount. */
  price: ReactNode
  /**
   * Figma's `show-quantity`: a quantity stepper at the bottom's end. Purchase modals leave it out, as the NAME
   * purchase does.
   */
  quantity?: ReactNode
}

/**
 * One item in a cart or a purchase (Figma `cart-item`): its item-card, then its name, its creator and its price on a
 * dark row.
 */
export function CartItem({ art, title, creator, price, quantity, className, ...rest }: CartItemProps) {
  return (
    <div {...rest} className={[styles.root, className].filter(Boolean).join(' ')}>
      <div className={styles.art}>{art}</div>
      <div className={styles.info}>
        <div className={styles.description}>
          <p className={styles.title}>{title}</p>
          {creator ? (
            <div className={styles.creator}>
              {creator.avatar != null ? (
                <span className={styles.avatar} aria-hidden="true">
                  {creator.avatar}
                </span>
              ) : null}
              <span className={styles.creatorName}>{creator.name}</span>
            </div>
          ) : null}
        </div>
        <div className={styles.bottom}>
          <div className={styles.price}>{price}</div>
          {quantity != null ? <div className={styles.quantity}>{quantity}</div> : null}
        </div>
      </div>
    </div>
  )
}
