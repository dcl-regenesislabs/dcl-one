// A Shop card's actions, shown on hover in place of its price row: trying it on (TAKE OFF or STOP while
// it is on), then BUY when it is bought in-world, else VIEW on the web Shop. A LAND card's: JUMP IN, then BUY.
// The item card's two share its 155px row (a 187px card), so its VIEW goes without the external mark: TAKE OFF and
// VIEW with it would need 171px. The LAND card's wider column keeps it.

import externalIcon from '../assets/external.svg'
import { pressedWith, type PressedWith } from './pressedWith'
import styles from './ShopCardActions.module.css'
import { Button, MaskIcon } from '@dcl/one-ui'

export function ShopCardActions({
  tryOn,
  buyInWorld,
  onBuy,
  onView
}: {
  /** Absent when the item can't be tried on. */
  tryOn?: { label: string; disabled?: boolean; title?: string; onClick: () => void }
  buyInWorld: boolean
  /** BUY, with how it was pressed. */
  onBuy: (input: PressedWith) => void
  /** Absent when the item has no page on the web Shop to view it on. */
  onView?: () => void
}): React.JSX.Element {
  return (
    <>
      {tryOn != null && (
        <Button appearance="hud" variant="secondary" size="card" className={styles.action} disabled={tryOn.disabled} title={tryOn.title} onClick={tryOn.onClick}>
          {tryOn.label}
        </Button>
      )}
      {buyInWorld ? (
        <Button appearance="hud" size="card" className={styles.action} onClick={(e) => onBuy(pressedWith(e))}>
          BUY
        </Button>
      ) : (
        onView != null && (
          <Button appearance="hud" variant="secondary" size="card" className={styles.action} onClick={onView}>
            VIEW
          </Button>
        )
      )}
    </>
  )
}

/** A LAND card's: JUMP IN to its parcel (absent without one to go to), then BUY on the web Shop (VIEW when it isn't on sale). */
export function ShopLandActions({ onJumpIn, onBuy, onSale }: { onJumpIn?: () => void; onBuy: () => void; onSale: boolean }): React.JSX.Element {
  return (
    <>
      {onJumpIn != null && (
        <Button appearance="hud" variant="secondary" size="card" className={styles.action} onClick={onJumpIn}>
          JUMP IN
        </Button>
      )}
      <Button appearance="hud" variant={onSale ? 'primary' : 'secondary'} size="card" className={styles.action} onClick={onBuy}>
        {onSale ? 'BUY' : 'VIEW'}
        {!onSale && <MaskIcon src={externalIcon} size={20} />}
      </Button>
    </>
  )
}
