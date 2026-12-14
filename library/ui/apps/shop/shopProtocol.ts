// The in-world Shop's purchase protocol between the HUD (app.html) and the web shell (/play), which holds
// the buyer's wallet. The HUD only says WHAT the buyer wants (an item, paid in Credits) and gets back an
// operation to follow; the shell reads the authoritative terms, asks the buyer to confirm in a dialog of
// its own, signs and submits. Nothing that decides a payment (calldata, typed data, the buyer, a spender,
// a relayer) crosses from the HUD: parseBuyRequest admits item references, how many of each, and display
// hints only. One item (BUY) and the cart's CHECKOUT are the same request: a list of one, or of the cart.
// A NAME (BUY NAME) is a request of its own: the NAME and the mode the shell said it buys NAMEs in, nothing
// else. Its operation is a variant of its own (the NAME, no items, no cart, and its mode), and every reader
// of operations (events and shop.status alike) goes through parseOperationEvent, which refuses a mix of the
// two. A HUD built before NAMEs reads `items: []` as no operation at all and drops it.

import { ADDRESS, CART_STAMP, MAX_PURCHASE_UNITS, sameItem, UINT, unitsOf, type ShopLine } from '@shop/cart/lines'
import { NAME_MAX_LENGTH, NAME_MIN_LENGTH } from '@shop/names/name'
import { ShellError } from '@explorer-core/lib/shellReply'

// The line rules are the Shop core's (@shop/cart/lines); this protocol names them as it always has.
export { ADDRESS, MAX_PURCHASE_UNITS, sameItem, UINT, unitsOf, type ShopLine }

export const SHOP_PROTOCOL = 1
export const SHOP_NAME_JOURNAL_DAMAGED = 'shop.nameJournalDamaged'

/** The methods the shell answers (`shellRequest`). */
export const SHOP_METHODS = {
  capabilities: 'shop.capabilities',
  balance: 'shop.balance',
  buy: 'shop.buy',
  buyName: 'shop.buyName',
  nameStatus: 'shop.nameStatus',
  status: 'shop.status',
  /** `{ v, operation }`: a mixed checkout's part left the cart, on a durable marker (its `cartReceipt`). */
  cartApplied: 'shop.cartApplied',
  /** `{ v, operation }`: the buyer settled a mixed checkout's part by hand from the cart (its `cartReceipt`). */
  cartResolved: 'shop.cartResolved'
} as const

/**
 * The code `shop.buy` and `shop.buyName` answer with while another purchase is open, or still opening (its
 * dialog's first step shows before the request that opens it is answered): that purchase's dialog says what
 * is going on, so the HUD sends the buyer nowhere else. Matched by its code (isShellError), never by its message,
 * from a shell whose capabilities say `codedErrors`.
 */
export const SHOP_BUSY = 'shop.busy'

/**
 * The words of that answer, unchanged since before codes: HUDs from before them still match these words, and a
 * shell from before them (no `codedErrors`) answers with these words alone. A HUD can outlive its shell page's
 * version, and the reverse: the HUD reloads in its frame while the page stays (for the rest of the session, if
 * it is never reloaded). So the HUD takes these exact words as busy from such a shell only, and this adapter goes
 * when those shells can no longer host this HUD: with the next SHOP_PROTOCOL, whose answers this HUD alone reads
 * (a release by itself reloads no open tab's page).
 */
export const LEGACY_SHOP_BUSY_MESSAGE = 'a purchase is already open'

/** That answer, as the shell throws it. */
export const shopBusy = (): ShellError => new ShellError(SHOP_BUSY, LEGACY_SHOP_BUSY_MESSAGE)

/** The message the shell posts as an operation moves on. */
export const SHOP_EVENT = 'bevy-shell:shop'

/** The web Shop's own wallet kinds: a browser wallet, or an in-app (managed) one (its host checks they match). */
export type ShopWalletKind = 'web3' | 'managed'

/**
 * How this shell buys a NAME. `simulation`: the whole flow is rehearsed (the real price, balance and
 * availability are read) and nothing is bought: no Credits are spent and the NAME is neither registered nor
 * reserved. `live`: it is registered. Absent: NAMEs aren't bought here, and the app sends the buyer to the
 * web Shop.
 */
export type ShopNamesMode = 'simulation' | 'live'
export const NAMES_MODES: readonly ShopNamesMode[] = ['simulation', 'live']

/** What the signed-in session can pay with here. `reason` says why it can't buy, when it can't. */
export interface ShopCapabilities {
  v: typeof SHOP_PROTOCOL
  /** The login's account (lowercase), null signed out. */
  buyer: string | null
  wallet: ShopWalletKind | null
  credits: boolean
  /** How the shell buys a NAME here (shop.buyName); absent where it doesn't. */
  namesMode?: ShopNamesMode
  /** Ethereum mainnet direct wallet registration, advertised only for a qualified sender. */
  nameEthereumMana?: true
  reason?: 'signedOut' | 'guest' | 'noWallet'
  /**
   * Whether the login may use the Marketplace (resales, bids, NAME offers): a web3 wallet that is how the account
   * signed in, here to sign as it (shop/market/access.tsx). Absent means it may not.
   */
  marketplace?: boolean
  /**
   * Whether this buyer is shown paying in MANA (the MANA equivalent under a price): the shell's one rule for every MANA
   * feature, which its own purchase dialog follows too. Absent means not.
   */
  mana?: boolean
  /**
   * Whether this managed (web2) buyer is shown MANA while it holds some: the same rule as `mana`, for an account the HUD
   * then shows MANA to while the header's MANA (shop.balance `mana: true`) is above zero. The shell's purchase dialog reads
   * the balance again itself. Absent means not.
   */
  manaWhenHeld?: boolean
  /**
   * Whether this shell's refusals carry a code (lib/shellReply), so the HUD tells a busy shell by SHOP_BUSY alone.
   * Absent from a shell from before codes, which says busy in LEGACY_SHOP_BUSY_MESSAGE's words only.
   */
  codedErrors?: boolean
  /**
   * Whether this shell delivers a mixed checkout's parts with a `cartReceipt` (and no `cart`), and takes shop.cartApplied
   * and shop.cartResolved for them. Absent: it delivers none, and the HUD says nothing of receipts in its requests.
   */
  cartReceipts?: boolean
  /**
   * It buys a cart only at the stamp of the cart the HUD read its lines from (shop.buy's `cartStamp`), and refuses a cart
   * request without one. Absent: the HUD sends none.
   */
  cartStamp?: boolean
}

/**
 * `shop.balance`'s params. `mana: false`: the Credits alone (ShopBalance with no `mana`), never waiting on the chain: the
 * HUD's Credits counter, the lobby and the Shop header's Credits. `mana: true`: the Shop header's MANA alone
 * (ShopManaBalance), read from the chain without the Credits, so neither waits on nor fails with the other; the shell
 * loads the Shop's code to answer it. No params: a HUD from before them, answered as it was then (ShopBalance, with its
 * `mana` where MANA pays here).
 */
export interface ShopBalanceParams {
  mana?: boolean
}

/** What MANA a `shop.balance` request asks for (ShopBalanceParams): `header`, `none`, or `legacy` (no params). */
export function balanceManaAsk(params: unknown): 'header' | 'none' | 'legacy' {
  const mana = typeof params === 'object' && params !== null ? (params as ShopBalanceParams).mana : undefined
  return mana === true ? 'header' : mana === false ? 'none' : 'legacy'
}

export interface ShopBalance {
  v: typeof SHOP_PROTOCOL
  /** Whole credits. */
  credits: number
  /**
   * The MANA the buyer holds on the chain the Shop settles on, in wei as a decimal string, for a buyer shown paying
   * in MANA (capabilities' `mana`), to a request with no params (ShopBalanceParams). Absent for any other buyer or
   * request, and when it couldn't be read in time.
   */
  mana?: string
}

/**
 * `shop.balance`'s answer to the Shop header's MANA read (ShopBalanceParams' `mana: true`): the MANA a buyer signed in
 * with a self-custody wallet holds, whether or not MANA pays here (capabilities' `mana`), in wei as decimal strings. Each
 * is absent for any other buyer, and when it couldn't be read in time.
 */
export interface ShopManaBalance {
  v: typeof SHOP_PROTOCOL
  /** On the chain the Shop settles on. */
  mana?: string
  /** On Ethereum (a NAME's and a LAND's currency). */
  ethereumMana?: string
}

export interface ShopBuyRequest {
  v: typeof SHOP_PROTOCOL
  /** Each item once, in the order to show them; at most MAX_PURCHASE_UNITS units in all. */
  items: ShopLine[]
  method: 'credits'
  /** Bought from the cart: its operations say so, for the app to take what they bought out of it. */
  cart?: true
  /**
   * This HUD takes a mixed checkout's parts by their `cartReceipt` (sent only to a shell whose capabilities say
   * `cartReceipts`): a shell may offer Credits and MANA together for a cart only to a HUD that says so.
   */
  receipts?: true
  /**
   * The stamp of the cart record the lines were read from (InWorldCart.checkoutSnapshot), on a cart request to a shell whose
   * capabilities say `cartStamp`: it buys only while the cart is still at it.
   */
  cartStamp?: string
  /** How BUY was pressed, so the dialog rings its first focus only for the keyboard. Cosmetic. */
  input?: 'pointer' | 'keyboard'
}

/** The testnet Credits rehearsal or direct Ethereum MANA registration. */
export type ShopBuyNameRequest = {
  v: typeof SHOP_PROTOCOL
  /** 2 to 15 ASCII letters or digits, as typed. */
  name: string
  /** How CLAIM NAME was pressed. Cosmetic. */
  input?: 'pointer' | 'keyboard'
} & ({ method: 'credits'; mode: 'simulation' } | {
  method: 'mana'
  mode: 'live'
  /** An existing live operation to reopen by its ID (the HUD's check of an ended checkout it allowed on the web). */
  operation?: string
  /** The HUD's ID for this CLAIM NAME: a Credits pick in the review it opens carries it back, however late. */
  claim?: string
})

/**
 * reviewing: the dialog is open (loading, confirming, or short of credits); processing: signing or
 * waiting for the chain; pending: handed off and not confirmed yet; then succeeded, failed or cancelled.
 */
export const OPERATION_STATES = ['reviewing', 'processing', 'pending', 'succeeded', 'failed', 'cancelled'] as const
export type ShopOperationState = (typeof OPERATION_STATES)[number]

export type ShopTerminalState = 'succeeded' | 'failed' | 'cancelled'
export const TERMINAL_STATES: readonly ShopOperationState[] = ['succeeded', 'failed', 'cancelled']
export const isTerminal = (state: ShopOperationState): state is ShopTerminalState => TERMINAL_STATES.includes(state)

interface ShopOperationBase {
  v: typeof SHOP_PROTOCOL
  operation: string
  /** Whose purchase it is (lowercase), as the shell holds it; null before anyone signed in. */
  buyer: string | null
  state: ShopOperationState
  txHash?: string | null
}

/**
 * A part of a cart's checkout paid with Credits and MANA together, as it leaves the cart: once it was bought, the buyer and
 * the operation (its enclosing operation's own), what it bought, when the shell recorded it bought, whether the shell
 * recorded the cart's acknowledgement (`acked`: nothing more to do), and whether it may still leave the cart on its own
 * (`auto`, within its window); past it, the buyer settles it by hand.
 */
export interface ShopCartReceipt {
  buyer: string
  operation: string
  items: ShopLine[]
  boughtAt: number
  acked: boolean
  auto: boolean
}

/** Items bought with Credits. */
export interface ShopItemOperation extends ShopOperationBase {
  /** What it buys: at least one. A request's items that settle in separate transactions are separate operations. */
  items: ShopLine[]
  /** Bought from the cart. */
  cart?: true
  /** A mixed checkout's part, bought: how it leaves the cart (ShopCartReceipt). Never beside `cart`. */
  cartReceipt?: ShopCartReceipt
  /** The buyer left its success dialog for the Backpack. */
  next?: 'backpack'
  /** With `next: 'backpack'`, on a checkout of several operations: all of them, in order, this one (its last) included.
   *  The dialog says Go to backpack for the whole checkout on its last part, so whoever follows another of its parts (the
   *  passport's BUY, answered with the part holding its item) knows the step is that purchase's too. */
  parts?: string[]
  /** Ended (cancelled or failed) because the buyer started it again from its dialog (TRY AGAIN, a changed price): the
   *  operation that carries it on, which the dialog shows next. */
  restartedAs?: string
  name?: undefined
  mode?: undefined
}

/** A NAME, bought (or, in `simulation`, rehearsed) with Credits. */
export interface ShopNameOperation extends ShopOperationBase {
  /** None: a NAME's operation buys no items. */
  items: []
  name: string
  /** `label`: an ended mainnet checkout, still followed, holds only its own NAME. */
  hold?: 'label'
  /** `web`: on a `label` hold, the buyer allowed buying that NAME on the web meanwhile. */
  retry?: 'web'
  mode: ShopNamesMode
  /**
   * What the buyer chose from its success dialog: a registered NAME (`live`) to wear as the avatar's name
   * (`assignName`), or a rehearsed one (`simulation`) to see over the avatar here, saved nowhere (`previewName`).
   * `credits`: a mainnet NAME's review ended for Credits (picked, or the only way that pays), which the HUD buys as it
   * buys a NAME with Credits.
   */
  next?: 'assignName' | 'previewName' | 'credits'
  /** With `next: 'credits'`: the HUD's claim (shop.buyName's `claim`) whose review ended for Credits. */
  claim?: string
  cart?: undefined
}

export type ShopOperation = ShopItemOperation | ShopNameOperation

export type ShopOperationEvent = ShopOperation & { type: typeof SHOP_EVENT }

/** A NAME exactly as registered: 2 to 15 ASCII letters or digits, nothing around them. */
export const NAME = new RegExp(`^[A-Za-z0-9]{${NAME_MIN_LENGTH},${NAME_MAX_LENGTH}}$`)


function object(value: unknown): Record<string, unknown> | null {
  return value != null && typeof value === 'object' && !Array.isArray(value) ? (value as Record<string, unknown>) : null
}

/** One `{ contract, itemId, quantity }`, or null; the contract lowercased. */
function parseLine(value: unknown): ShopLine | null {
  const line = object(value)
  if (!line || Object.keys(line).some((k) => k !== 'contract' && k !== 'itemId' && k !== 'quantity')) return null
  const { contract, itemId, quantity } = line
  if (typeof contract !== 'string' || !ADDRESS.test(contract) || typeof itemId !== 'string' || !UINT.test(itemId)) return null
  if (typeof quantity !== 'number' || !Number.isSafeInteger(quantity) || quantity < 1 || quantity > MAX_PURCHASE_UNITS) return null
  return { contract: contract.toLowerCase(), itemId, quantity }
}

/** A list of lines: at least one, each item once, at most MAX_PURCHASE_UNITS units in all; or null. */
export function parseLines(value: unknown): ShopLine[] | null {
  if (!Array.isArray(value) || value.length === 0 || value.length > MAX_PURCHASE_UNITS) return null
  const lines: ShopLine[] = []
  for (const v of value) {
    const line = parseLine(v)
    if (!line || lines.some((l) => l.contract === line.contract && l.itemId === line.itemId)) return null
    lines.push(line)
  }
  return lines.reduce((n, l) => n + l.quantity, 0) <= MAX_PURCHASE_UNITS ? lines : null
}

/** The HUD's buy request, or a thrown error naming what is wrong with it. Unknown fields are refused. */
export function parseBuyRequest(params: unknown): ShopBuyRequest {
  const p = object(params)
  if (!p) throw new Error('bad shop.buy request')
  const extra = Object.keys(p).filter((k) => !['v', 'items', 'method', 'cart', 'receipts', 'cartStamp', 'input'].includes(k))
  if (extra.length > 0) throw new Error(`unexpected shop.buy fields: ${extra.join(', ')}`)
  if (p.v !== SHOP_PROTOCOL) throw new Error('unsupported shop protocol version')
  const items = parseLines(p.items)
  if (!items) throw new Error('bad shop.buy items')
  if (p.method !== 'credits') throw new Error('unsupported shop.buy method')
  if (p.cart !== undefined && p.cart !== true) throw new Error('bad shop.buy cart')
  if (p.receipts !== undefined && p.receipts !== true) throw new Error('bad shop.buy receipts')
  if (p.cartStamp !== undefined && (typeof p.cartStamp !== 'string' || !CART_STAMP.test(p.cartStamp) || p.cart !== true)) throw new Error('bad shop.buy cartStamp')
  if (p.input !== undefined && p.input !== 'pointer' && p.input !== 'keyboard') throw new Error('bad shop.buy input')
  const input = p.input as ShopBuyRequest['input']
  return {
    v: SHOP_PROTOCOL,
    items,
    method: 'credits',
    ...(p.cart ? { cart: true as const } : {}),
    ...(p.receipts ? { receipts: true as const } : {}),
    ...(typeof p.cartStamp === 'string' ? { cartStamp: p.cartStamp } : {}),
    ...(input ? { input } : {})
  }
}

/** A cart's stamp as a buy request carries it: a random id. */

const isNamesMode = (value: unknown): value is ShopNamesMode => (NAMES_MODES as readonly unknown[]).includes(value)

/**
 * The HUD's BUY NAME request, or a thrown error naming what is wrong with it. Unknown fields are refused,
 * and nothing in it decides the purchase: the price, the buyer and what is called are the shell's own.
 */
const UUID_V4ISH = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/

export function parseBuyNameRequest(params: unknown): ShopBuyNameRequest {
  const p = object(params)
  if (!p) throw new Error('bad shop.buyName request')
  const extra = Object.keys(p).filter((k) => !['v', 'name', 'method', 'mode', 'input', 'operation', 'claim'].includes(k))
  if (extra.length > 0) throw new Error(`unexpected shop.buyName fields: ${extra.join(', ')}`)
  if (p.v !== SHOP_PROTOCOL) throw new Error('unsupported shop protocol version')
  if (typeof p.name !== 'string' || !NAME.test(p.name)) throw new Error('bad shop.buyName name')
  if (p.input !== undefined && p.input !== 'pointer' && p.input !== 'keyboard') throw new Error('bad shop.buyName input')
  const base = { v: SHOP_PROTOCOL as typeof SHOP_PROTOCOL, name: p.name, ...(p.input ? { input: p.input as ShopBuyNameRequest['input'] } : {}) }
  if (p.operation !== undefined && (p.method !== 'mana' || typeof p.operation !== 'string' || !UUID_V4ISH.test(p.operation))) throw new Error('bad shop.buyName operation')
  if (p.claim !== undefined && (p.method !== 'mana' || p.operation !== undefined || typeof p.claim !== 'string' || !UUID_V4ISH.test(p.claim))) throw new Error('bad shop.buyName claim')
  if (p.method === 'credits' && p.mode === 'simulation') return { ...base, method: 'credits', mode: 'simulation' }
  if (p.method === 'mana' && p.mode === 'live') return { ...base, method: 'mana', mode: 'live', ...(p.operation !== undefined ? { operation: p.operation as string } : {}), ...(p.claim !== undefined ? { claim: p.claim as string } : {}) }
  throw new Error('unsupported shop.buyName method or mode')
}

/** `{ v, operation }` for shop.cartApplied and shop.cartResolved: the operation id, or a thrown error. */
export function parseCartAck(params: unknown): string {
  const p = object(params)
  if (!p || Object.keys(p).some((k) => k !== 'v' && k !== 'operation')) throw new Error('bad cart acknowledgement')
  if (p.v !== SHOP_PROTOCOL) throw new Error('unsupported shop protocol version')
  return parseOperationRef({ operation: p.operation })
}

/** An operation id as shop.status and the acknowledgements take one. */
const OPERATION_REF = /^[0-9a-f-]{8,64}$/

/** Whether two lists name the same items at the same quantities, in any order. */
const sameLines = (a: readonly ShopLine[], b: readonly ShopLine[]): boolean =>
  a.length === b.length && a.every((l) => b.some((m) => m.contract === l.contract && m.itemId === l.itemId && m.quantity === l.quantity))

/**
 * A `cartReceipt` bound to its enclosing operation: a succeeded item operation's own buyer and id (one an acknowledgement
 * can name), exactly its lines at their quantities, a finite time it was bought, and both flags; or null.
 */
function parseCartReceipt(
  value: unknown,
  enclosing: { operation: string; buyer: string | null; state: string; items: readonly ShopLine[] }
): ShopCartReceipt | null {
  const r = object(value)
  if (!r || Object.keys(r).some((k) => !['buyer', 'operation', 'items', 'boughtAt', 'acked', 'auto'].includes(k))) return null
  if (enclosing.state !== 'succeeded' || enclosing.buyer === null || !OPERATION_REF.test(enclosing.operation)) return null
  if (typeof r.buyer !== 'string' || r.buyer.toLowerCase() !== enclosing.buyer || r.operation !== enclosing.operation) return null
  const items = parseLines(r.items)
  if (!items || !sameLines(items, enclosing.items)) return null
  if (typeof r.boughtAt !== 'number' || !Number.isFinite(r.boughtAt) || r.boughtAt <= 0) return null
  if (typeof r.acked !== 'boolean' || typeof r.auto !== 'boolean') return null
  return { buyer: enclosing.buyer, operation: enclosing.operation, items, boughtAt: r.boughtAt, acked: r.acked, auto: r.auto }
}

/** An operation's id, as the shell makes them. */
const OPERATION_ID = /^[0-9a-f-]{8,64}$/

/** `{ operation }` for shop.status. */
export function parseOperationRef(params: unknown): string {
  const p = object(params)
  const id = p?.operation
  if (typeof id !== 'string' || !OPERATION_ID.test(id)) throw new Error('bad shop.status request')
  return id
}

/** A checkout's operations beside its Go to backpack: two or more distinct operation ids, `operation` (its last part) last. */
function checkoutParts(parts: unknown, operation: string, next: unknown): parts is string[] {
  if (next !== 'backpack' || !Array.isArray(parts) || parts.length < 2 || parts[parts.length - 1] !== operation) return false
  // Every slot, a hole too (which every() would skip), is an operation's id.
  for (const part of parts) if (typeof part !== 'string' || !OPERATION_ID.test(part)) return false
  return new Set(parts).size === parts.length
}

/**
 * A shell event (or one of shop.status's operations, given the event's `type`) the HUD can trust the shape
 * of; the source and origin are checked by onShellMessage. Exactly one of two variants, or null:
 * - items: at least one line, no `name` or `mode`, `cart` only as true, `next: 'backpack'` only once
 *   it succeeded, `parts` only beside it (two or more distinct operation ids, this one last), and `restartedAs`
 *   (another operation's id) only once it was cancelled or failed;
 * - a NAME: a valid NAME, `items: []`, no `cart`, an explicit mode, no transaction for a simulation, and
 *   `next` only once it succeeded: `assignName` for a live NAME, `previewName` for a simulated one.
 */
export function parseOperationEvent(message: Record<string, unknown>): ShopOperation | null {
  if (message.type !== SHOP_EVENT || message.v !== SHOP_PROTOCOL) return null
  const { operation, buyer, state, items, name, mode, cart, next, txHash, cartReceipt, restartedAs, parts } = message
  if (typeof operation !== 'string' || typeof state !== 'string' || !(OPERATION_STATES as readonly string[]).includes(state)) return null
  if (buyer !== null && (typeof buyer !== 'string' || !ADDRESS.test(buyer))) return null
  if (txHash !== undefined && txHash !== null && typeof txHash !== 'string') return null
  if (cart !== undefined && cart !== true) return null
  const base: ShopOperationBase = {
    v: SHOP_PROTOCOL,
    operation,
    buyer: buyer === null ? null : buyer.toLowerCase(),
    state: state as ShopOperationState,
    ...(txHash !== undefined ? { txHash: txHash as string | null } : {})
  }
  const hold = message.hold
  if (hold !== undefined && (hold !== 'label' || typeof name !== 'string' || mode !== 'live' || state !== 'pending' || !buyer)) return null
  const retry = message.retry
  if (retry !== undefined && (retry !== 'web' || hold !== 'label')) return null
  const claim = message.claim
  if (claim !== undefined && (next !== 'credits' || typeof claim !== 'string' || !UUID_V4ISH.test(claim))) return null
  const succeeded = state === 'succeeded'
  if (name === undefined) {
    if (mode !== undefined) return null
    const lines = parseLines(items)
    if (!lines) return null
    if (next !== undefined && !(next === 'backpack' && succeeded)) return null
    if (restartedAs !== undefined && (typeof restartedAs !== 'string' || !OPERATION_ID.test(restartedAs) || restartedAs === operation || (state !== 'cancelled' && state !== 'failed'))) return null
    if (parts !== undefined && !checkoutParts(parts, operation, next)) return null
    // A mixed checkout's part leaves the cart by its receipt alone, never as a cart purchase too.
    const receipt = cartReceipt === undefined ? undefined : cart === undefined ? parseCartReceipt(cartReceipt, { ...base, items: lines }) : null
    if (receipt === null) return null
    return {
      ...base,
      items: lines,
      ...(cart ? { cart: true as const } : {}),
      ...(receipt ? { cartReceipt: receipt } : {}),
      ...(next ? { next: 'backpack' as const } : {}),
      ...(parts !== undefined ? { parts: [...(parts as string[])] } : {}),
      ...(restartedAs !== undefined ? { restartedAs: restartedAs as string } : {})
    }
  }
  if (typeof name !== 'string' || !NAME.test(name) || !Array.isArray(items) || items.length !== 0 || cart !== undefined || cartReceipt !== undefined || restartedAs !== undefined || parts !== undefined || !isNamesMode(mode)) return null
  if (mode === 'simulation' && typeof txHash === 'string') return null
  if (next !== undefined && !(succeeded && ((mode === 'live' && next === 'assignName') || (mode === 'simulation' && next === 'previewName'))) &&
      !(mode === 'live' && state === 'cancelled' && next === 'credits')) return null
  return { ...base, items: [], name, mode, ...(hold ? { hold } : {}), ...(retry ? { retry } : {}), ...(claim ? { claim } : {}), ...(next ? { next: next as ShopNameOperation['next'] } : {}) }
}
