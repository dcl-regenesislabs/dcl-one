// The error popup with the connection-lost icon (connection-lost-modal.md), behind Connection
// Lost, Connection Error and (with one button) Session Ended. Its owner closes it: no ×, no scrim
// click, no Escape.
import { useState } from 'react'
import { ModalShell, openPopup } from '../../design'
import connectionLostIcon from './connection-lost.png'
import floorLight from './modal-light.png'
import styles from './ConnectivityFeedback.module.css'
import { Button } from '@dcl/one-ui'

export interface ErrorPopupInput {
  title: string
  description: string
  /** Exit Application: the popup closes before it runs, unless `stayOnExit`. */
  exit: () => void
  /** Keep the popup up after Exit Application: leaving is the only way on, so a page or engine
   *  that does not go at once must not show the world behind it. */
  stayOnExit?: boolean
  /** The second button, beside Exit Application. A pending promise disables it. */
  retry?: { label: string; run: () => void | Promise<void> }
}

function RetryButton({ label, run }: { label: string; run: () => void | Promise<void> }) {
  const [pending, setPending] = useState(false)
  return <Button appearance="hud" className={styles.retry} disabled={pending} aria-busy={pending} onClick={async () => {
    if (pending) return
    setPending(true)
    try { await run() }
    catch { /* Keep Exit/Retry available if the engine cannot accept the request. */ }
    finally { setPending(false) }
  }}>{label}</Button>
}

/** Opens the popup; the returned handle closes it. */
export function openErrorPopup(input: ErrorPopupInput): () => void {
  const dismiss = openPopup(() => (
    <ModalShell width={600} className={styles.modal} bodyless role="alertdialog" ariaLabel={input.title} closeButton={false}>
      <div className={styles.content}>
        <img className={styles.floor} src={floorLight} alt="" />
        <img className={styles.icon} src={connectionLostIcon} alt="" />
        <h2 className={styles.title}>{input.title}</h2>
        <p className={styles.description}>{input.description}</p>
        <div className={input.retry == null ? `${styles.actions} ${styles.single}` : styles.actions}>
          <Button appearance="hud" variant="secondary" className={styles.exit} onClick={() => { if (input.stayOnExit !== true) dismiss(); input.exit() }}>Exit Application</Button>
          {input.retry != null && <RetryButton label={input.retry.label} run={input.retry.run} />}
        </div>
      </div>
    </ModalShell>
  ), { className: styles.backdrop, backdropClickCloses: false, confirmClose: () => false })
  return dismiss
}
