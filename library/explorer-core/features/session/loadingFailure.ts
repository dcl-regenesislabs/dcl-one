// The screens that end an entry: Session Ended when another sign-in of the account took the
// session, and Connection Error when a loading gives up after its time or the first multiplayer
// connection never came (the engine waits 30 s for it).

/** How long any loading screen may stay up before Connection Error offers a way out. */
export const LOADING_TIMEOUT_MS = 120_000

export type LoadingFailure = 'sessionEnded' | 'connectionError'

export const SESSION_ENDED = {
  title: 'Session Ended',
  description: 'Your Session was ended because your account logged from another location.'
}

export const LOADING_CONNECTION_ERROR = {
  title: 'Connection Error',
  description: 'We were unable to connect to Decentraland. Please verify your connection and retry.'
}

/** The screen to show, Session Ended first: it only exits. */
export function loadingFailure(input: { sessionEnded: boolean; firstConnectionFailed: boolean; loadingTimedOut: boolean }): LoadingFailure | null {
  if (input.sessionEnded) return 'sessionEnded'
  if (input.firstConnectionFailed || input.loadingTimedOut) return 'connectionError'
  return null
}
