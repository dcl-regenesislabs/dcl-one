import { useEffect, useRef } from 'react'
import type { ConnectivityState } from '../session/useConnectivity'
import { openErrorPopup } from './ErrorPopup'
import styles from './ConnectivityFeedback.module.css'
import { Panel } from '@dcl/one-ui'

const SCOPES: Record<string, string> = { realm: 'Realm room', scene: 'Scene room', private_chat: 'Private chat', pulse: 'Avatars' }
const STATES: Record<string, string> = {
  denied: 'access denied', identity_conflict: 'this identity is connected elsewhere',
  invalid: 'connection settings are invalid', credentials_required: 'new credentials are required',
  reconnecting: 'reconnecting', failed: 'connection failed', disconnected: 'disconnected', paused: 'paused',
  // still connecting after its grace (the engine's 30 s): the player is in without that service
  not_connected: 'not connected'
}
/** The engine retries the scene room by itself and play goes on without it, so its drops sit in a corner. */
const QUIET_SCENE = new Set(['reconnecting', 'failed', 'disconnected', 'not_connected'])

/** The engine owns the dialog lifetime; recovery retracts it without signing out. */
export function ConnectivityFeedback({ state, retry, exit }: { state: ConnectivityState | null; retry: () => void | Promise<void>; exit: () => void }) {
  const actions = useRef({ retry, exit })
  actions.current = { retry, exit }
  const lost = state?.connectionLost === true
  useEffect(() => {
    if (!lost) return
    // Only a recovered engine snapshot dismisses the warning.
    // The owner handle bypasses the Escape guard when Exit is chosen.
    const dismiss = openErrorPopup({
      title: 'Connection Lost',
      description: 'You appear to be offline. Please check your internet connection and retry.',
      exit: () => actions.current.exit(),
      retry: { label: 'Retry', run: () => actions.current.retry() }
    })
    return dismiss
  }, [lost])
  const messages = [...new Set(state?.rooms.flatMap(room => {
    const scope = SCOPES[room.scope]
    const reason = STATES[room.state]
    return scope && reason ? [`${scope}: ${reason}`] : []
  }) ?? [])]
  if (lost || messages.length === 0) return null
  const quiet = state!.rooms.every(room => !STATES[room.state] || (room.scope === 'scene' && QUIET_SCENE.has(room.state)))
  return <Panel role="status" aria-label="Multiplayer status" className={quiet ? styles.quiet : styles.status}>{messages.map(message => <div key={message}>{message}</div>)}</Panel>
}
