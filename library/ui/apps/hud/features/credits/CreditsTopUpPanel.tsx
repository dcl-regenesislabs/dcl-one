// The Buy Credits panel, drawn over the app by the host that can order a pack (the Sites /play web shell): the
// buyer picks a pack, the host opens the payment page in another tab, and the panel waits for the payment there.
// Its steps: loading, the packs (or that they couldn't be read), the payment page being asked for, waiting for the
// payment, a payment not seen in the watch's time, the Credits granted, and failed (RETRY where it can help).

import { Button, Spinner } from '@dcl/one-ui'
import { ArmedButton, Modal, ModalActions, ModalTitle } from '../../design'
import coin from '../../assets/sidebar-shop/credits.svg?no-inline'
import { wholeCredits } from './useCredits'
import { packPrice, type CreditsTopUpHandlers, type CreditsTopUpView, type TopUpPack } from './topUpTypes'
import styles from './CreditsTopUpPanel.module.css'

const TITLE = 'Choose your Credits Pack'

function Balance({ credits }: { credits: number | null }): React.JSX.Element | null {
  if (credits == null) return null
  return (
    <p className={styles.balance}>
      My credits balance:
      <img className={styles.coin} src={coin} alt="" draggable={false} />
      <span className={styles.balanceValue}>{wholeCredits(credits)}</span>
    </p>
  )
}

function Pack({ pack, onBuy }: { pack: TopUpPack; onBuy?: (packId: string) => void }): React.JSX.Element {
  return (
    <li className={styles.pack} data-best={pack.bestValue || undefined}>
      {pack.bestValue && <span className={styles.badge}>BEST VALUE</span>}
      <img className={styles.art} src={pack.artUrl ?? coin} alt="" draggable={false} />
      <span className={styles.credits}>{wholeCredits(pack.credits)}</span>
      <span className={styles.unit}>CREDITS</span>
      <span className={styles.price}>{packPrice(pack.usd)}</span>
      {/* The packs replace the loading step under the pointer: a second click of the press that opened it must not buy. */}
      <ArmedButton aria-label={`Buy ${wholeCredits(pack.credits)} Credits for ${packPrice(pack.usd)}`} onClick={() => onBuy?.(pack.id)}>
        BUY
      </ArmedButton>
    </li>
  )
}

function Close({ onClose, label = 'CLOSE' }: { onClose: () => void; label?: string }): React.JSX.Element {
  return (
    <ModalActions>
      <Button appearance="hud" variant="secondary" onClick={onClose}>
        {label}
      </Button>
    </ModalActions>
  )
}

export function CreditsTopUpPanel({ view, handlers }: { view: CreditsTopUpView; handlers: CreditsTopUpHandlers }): React.JSX.Element {
  switch (view.step) {
    case 'loading':
      return (
        <Modal ariaLabel={TITLE} width={480}>
          <ModalTitle title={TITLE} onClose={handlers.onClose} />
          <div className={styles.loading}>
            <Spinner variant="thin" />
          </div>
        </Modal>
      )
    case 'packs':
      return (
        <Modal ariaLabel={TITLE} width={Math.min(4, view.packs.length) * 184 + 64}>
          <ModalTitle title={TITLE} onClose={handlers.onClose} />
          <Balance credits={view.balance} />
          <ul className={styles.packs}>
            {view.packs.map((pack) => (
              <Pack key={pack.id} pack={pack} onBuy={handlers.onBuy} />
            ))}
          </ul>
        </Modal>
      )
    case 'packsFailed':
      return (
        <Modal ariaLabel={TITLE} width={480}>
          <ModalTitle title={TITLE} onClose={handlers.onClose} />
          <p className={styles.message}>The Credits packs couldn&apos;t be loaded. Please try again.</p>
          <ModalActions>
            <Button appearance="hud" variant="secondary" onClick={handlers.onClose}>
              CLOSE
            </Button>
            <Button appearance="hud" onClick={handlers.onRetry}>
              RETRY
            </Button>
          </ModalActions>
        </Modal>
      )
    case 'creating':
    case 'waiting':
      return (
        <Modal ariaLabel="Complete your transaction in the browser window" width={480}>
          <div className={styles.status} role="status">
            <span className={styles.title}>COMPLETE YOUR TRANSACTION IN THE BROWSER WINDOW</span>
            <Spinner variant="thin" />
            <span className={styles.note}>
              {view.step === 'creating' ? 'Opening the payment page...' : 'Continue the purchase in your browser. Your Credits are added here once the payment completes.'}
            </span>
            {view.step === 'waiting' && view.url && (
              <a className={styles.link} href={view.url} target="_blank" rel="noopener noreferrer">
                Open the payment page
              </a>
            )}
          </div>
          {/* Closing stops nothing: a payment made in the other tab is still granted. */}
          <Close onClose={handlers.onClose} />
        </Modal>
      )
    case 'unsettled':
      return (
        <Modal ariaLabel="We haven't seen your payment yet" width={480}>
          <div className={styles.status} role="status">
            <span className={styles.title}>We haven&apos;t seen your payment yet</span>
            <span className={styles.note}>If you completed it, your {wholeCredits(view.pack.credits)} Credits are added to your balance as soon as it is confirmed. You can close this window.</span>
          </div>
          <Close onClose={handlers.onClose} />
        </Modal>
      )
    case 'credited':
      return (
        <Modal ariaLabel="You're stocked up!" width={480}>
          <div className={styles.status} role="status">
            <img className={styles.granted} src={view.artUrl ?? coin} alt="" draggable={false} />
            <span className={styles.title}>You&apos;re stocked up!</span>
            <span className={styles.grantedCredits}>+{wholeCredits(view.credits)} Credits</span>
            <Balance credits={view.balance} />
          </div>
          <ModalActions>
            <Button appearance="hud" onClick={handlers.onClose}>
              DONE
            </Button>
          </ModalActions>
        </Modal>
      )
    case 'failed':
      return (
        <Modal ariaLabel="Something Went Wrong" width={420} role="alertdialog">
          <ModalTitle title="Something Went Wrong" onClose={handlers.onClose} />
          <p className={styles.message}>{view.message}</p>
          <ModalActions>
            <Button appearance="hud" variant="secondary" onClick={handlers.onClose}>
              CLOSE
            </Button>
            {view.retry && (
              <Button appearance="hud" onClick={handlers.onRetry}>
                RETRY
              </Button>
            )}
          </ModalActions>
        </Modal>
      )
  }
}
