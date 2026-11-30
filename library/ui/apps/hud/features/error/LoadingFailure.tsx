// The screens that end an entry (explorer-core/features/session/loadingFailure.ts): Session Ended
// only exits; Connection Error exits, or on the web goes back to the lobby with Continue. Both stay
// until their cause ends: a loading that finishes after its time closes Connection Error.
import { useEffect, useState } from 'react'
import { LOADING_CONNECTION_ERROR, LOADING_TIMEOUT_MS, SESSION_ENDED, loadingFailure } from '@explorer-core/features/session/loadingFailure'
import { isNativeHud } from '@hud-host'
import { exitApplication } from '../gate/exitApplication'
import { returnToLobby } from '../gate/returnToLobby'
import type { ConnectivityState } from '../session/useConnectivity'
import { openErrorPopup } from './ErrorPopup'

export function LoadingFailure({ loading, state }: { loading: boolean; state: ConnectivityState | null }) {
  const [timedOut, setTimedOut] = useState(false)
  useEffect(() => {
    if (!loading) return
    const timer = setTimeout(() => setTimedOut(true), LOADING_TIMEOUT_MS)
    return () => {
      clearTimeout(timer)
      setTimedOut(false)
    }
  }, [loading])
  const failure = loadingFailure({
    sessionEnded: state?.sessionEnded === true,
    firstConnectionFailed: state?.firstConnectionFailed === true,
    loadingTimedOut: loading && timedOut
  })
  useEffect(() => {
    if (failure === 'sessionEnded') return openErrorPopup({ ...SESSION_ENDED, exit: exitApplication, stayOnExit: true })
    if (failure === 'connectionError') {
      return openErrorPopup({
        ...LOADING_CONNECTION_ERROR,
        exit: exitApplication,
        stayOnExit: true,
        // the desktop engine can't return to the lobby once a world is entered
        retry: isNativeHud() ? undefined : { label: 'Continue', run: returnToLobby }
      })
    }
  }, [failure])
  return null
}
