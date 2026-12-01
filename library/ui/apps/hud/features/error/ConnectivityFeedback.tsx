import { useEffect, useRef, useState } from 'react'
import { ModalShell, openPopup } from '../../design'
import type { ConnectivityState } from '../session/useConnectivity'
import connectionLostIcon from './connection-lost.png'
import floorLight from './modal-light.png'
import styles from './ConnectivityFeedback.module.css'
import { Button, Panel } from '@dcl/one-ui'

const SCOPES: Record<string, string> = { realm: 'Realm room', scene: 'Scene room', private_chat: 'Private chat' }
const STATES: Record<string, string> = {
  denied: 'access denied', identity_conflict: 'this identity is connected elsewhere',
  invalid: 'connection settings are invalid', credentials_required: 'new credentials are required',
  reconnecting: 'reconnecting', failed: 'connection failed', disconnected: 'disconnected', paused: 'paused'
}
/** The engine retries the scene room by itself and play goes on without it, so its drops sit in a corner. */
const QUIET_SCENE = new Set(['reconnecting', 'failed', 'disconnected'])

function RetryButton({ retry }: { retry: () => void | Promise<void> }) {
  const [pending, setPending] = useState(false)
  return <Button appearance="hud" className={styles.retry} disabled={pending} aria-busy={pending} onClick={async () => {
    if (pending) return
    setPending(true)
    try { await retry() }
    catch { /* Keep Exit/Retry available if the engine cannot accept the request. */ }
    finally { setPending(false) }
  }}>Retry</Button>
}

/** The engine owns the dialog lifetime; recovery retracts it without signing out. A scene room
 *  denied for a scene or world ban (`sceneBanned`) says nothing here: the ban notice and the
 *  minimap's mark already tell why. */
export function ConnectivityFeedback({ state, retry, exit, sceneBanned = false }: {
  state: ConnectivityState | null; retry: () => void | Promise<void>; exit: () => void; sceneBanned?: boolean
}) {
  const actions = useRef({ retry, exit })
  actions.current = { retry, exit }
  const lost = state?.connectionLost === true
  useEffect(() => {
    if (!lost) return
    // Only a recovered engine snapshot dismisses the warning.
    // The owner handle bypasses the Escape guard when Exit is chosen.
    const dismiss = openPopup(() => (
      <ModalShell width={600} className={styles.modal} bodyless role="alertdialog" ariaLabel="Connection Lost" closeButton={false}>
        <div className={styles.content}>
          <img className={styles.floor} src={floorLight} alt="" />
          <img className={styles.icon} src={connectionLostIcon} alt="" />
          <h2 className={styles.title}>Connection Lost</h2>
          <p className={styles.description}>You appear to be offline. Please check your internet connection and retry.</p>
          <div className={styles.actions}>
            <Button appearance="hud" variant="secondary" className={styles.exit} onClick={() => { dismiss(); actions.current.exit() }}>Exit Application</Button>
            <RetryButton retry={() => actions.current.retry()} />
          </div>
        </div>
      </ModalShell>
    ), { className: styles.backdrop, backdropClickCloses: false, confirmClose: () => false })
    return dismiss
  }, [lost])
  const rooms = state?.rooms.filter(room => !(sceneBanned && room.scope === 'scene' && room.state === 'denied')) ?? []
  const messages = [...new Set(rooms.flatMap(room => {
    const scope = SCOPES[room.scope]
    const reason = STATES[room.state]
    return scope && reason ? [`${scope}: ${reason}`] : []
  }))]
  if (lost || messages.length === 0) return null
  const quiet = rooms.every(room => !STATES[room.state] || (room.scope === 'scene' && QUIET_SCENE.has(room.state)))
  return <Panel role="status" aria-label="Multiplayer status" className={quiet ? styles.quiet : styles.status}>{messages.map(message => <div key={message}>{message}</div>)}</Panel>
}
