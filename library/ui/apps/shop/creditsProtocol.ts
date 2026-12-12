// The Buy Credits protocol between the app frame (the HUD, the in-world Shop) and the web shell (/play), which
// holds the login the pack orders are signed with. The app only asks for the dialog; the shell lists the packs,
// takes the buyer's choice in a dialog of its own, opens the payment page and watches the order until the Credits
// are granted. Nothing that decides a payment crosses from the app: parseCreditsOpen admits how it was pressed only.

export const CREDITS_PROTOCOL = 1

/** The methods the shell answers (`shellRequest`). */
export const CREDITS_METHODS = {
  capabilities: 'credits.capabilities',
  open: 'credits.open'
} as const

/** The message the shell posts when an order's Credits were granted, for the app to read the balance again. */
export const CREDITS_EVENT = 'bevy-shell:credits'

/** The code `credits.open` answers with while another dialog is up over the app. */
export const CREDITS_BUSY = 'credits.busy'
/** The code `credits.open` answers with when this session can't buy Credits here. */
export const CREDITS_UNAVAILABLE = 'credits.unavailable'

/** Whether the signed-in session can buy Credits here, and why not when it can't. */
export interface CreditsCapabilities {
  v: typeof CREDITS_PROTOCOL
  available: boolean
  /** `paused`: the node's card switch (`dapps-shop-credits-card`) is off. */
  reason?: 'signedOut' | 'guest' | 'paused'
}

export interface CreditsOpenRequest {
  v: typeof CREDITS_PROTOCOL
  /** How it was pressed, so the dialog rings its first focus only for the keyboard. Cosmetic. */
  input?: 'pointer' | 'keyboard'
}

/** What the shell posts when an order's Credits were granted. */
export interface CreditsEvent {
  type: typeof CREDITS_EVENT
  v: typeof CREDITS_PROTOCOL
  state: 'credited'
}

const object = (v: unknown): Record<string, unknown> | null => (v != null && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : null)

/** The app's request to open the dialog, or a thrown error naming what is wrong with it. Unknown fields are refused. */
export function parseCreditsOpen(params: unknown): CreditsOpenRequest {
  const p = object(params)
  if (!p) throw new Error('bad credits.open request')
  const extra = Object.keys(p).filter((k) => k !== 'v' && k !== 'input')
  if (extra.length > 0) throw new Error('unexpected credits.open fields: ' + extra.join(', '))
  if (p.v !== CREDITS_PROTOCOL) throw new Error('unsupported credits protocol version')
  if (p.input !== undefined && p.input !== 'pointer' && p.input !== 'keyboard') throw new Error('bad credits.open input')
  return { v: CREDITS_PROTOCOL, ...(p.input ? { input: p.input } : {}) }
}

/** The shell's capabilities answer as the app reads it: anything it can't read is "unavailable". */
export function parseCreditsCapabilities(value: unknown): CreditsCapabilities {
  const p = object(value)
  if (!p || p.v !== CREDITS_PROTOCOL || typeof p.available !== 'boolean') return { v: CREDITS_PROTOCOL, available: false }
  return { v: CREDITS_PROTOCOL, available: p.available }
}

/** Whether a posted message is the shell's "Credits granted". */
export function isCreditsEvent(value: unknown): value is CreditsEvent {
  const p = object(value)
  return p != null && p.type === CREDITS_EVENT && p.v === CREDITS_PROTOCOL && p.state === 'credited'
}
