// The web shell's side of Buy Credits (creditsProtocol). The app asks for the dialog; this lists the packs and
// the buyer's balance over the app (./overlay), and BUY on a pack orders it as the login's account, sends a tab to
// the payment page the node answers with, and watches the order until its Credits are granted. The order is
// signed with the login's key, which only this page holds; no wallet signs, so any account that is not a guest
// can buy.
//
// The payment happens in the other tab, so the watch is what tells this page how it went: every 1.5 s for a
// minute, then every 10 s for ten more. Closing the dialog stops nothing: an order paid after it was closed is
// still granted by the node, and the app is still told, so its balance is read again.

import type { ReviewToken } from '@shop/model/review'
import { isShopApiError } from '@shop/api/client'
import { createShopClient, type ShopClient } from '@shop/api/shop'
import type { ShopSigner } from '@shop/api/signer'
import { getUsdBalance } from '@shop/credits/credits'
import { loginExpired, rootAddress, type StoredLogin } from '@explorer-core/features/auth/sso'
import { ShellError } from '@explorer-core/lib/shellReply'
import {
  CREDITS_BUSY,
  CREDITS_EVENT,
  CREDITS_METHODS,
  CREDITS_PROTOCOL,
  CREDITS_UNAVAILABLE,
  parseCreditsOpen,
  type CreditsCapabilities,
  type CreditsEvent
} from '@dcl/one-ui/apps/shop/creditsProtocol'
import type { CreditsTopUpHandlers, CreditsTopUpView, TopUpPack } from '@hud/features/credits/topUpTypes'
import { hostApiOptions } from '../../shop/api/host'
import { fetchCreditPacks, type CreditPack } from '@shop/credits/packs'
import { createPackCheckout, pollCreditGrant, type CheckoutSession, type OrderStatus } from '@dcl/one-ui/apps/shop/credits/payments'
import { loginSigner } from '../loginSigner'
import { isSafeImageUrl } from '../safeDisplay'

/** The watch while the buyer is most likely paying, then while the payment may still land. */
const WATCH_FIRST = { intervalMs: 1_500, timeoutMs: 60_000 }
const WATCH_THEN = { intervalMs: 10_000, timeoutMs: 10 * 60_000 }

const NOT_AVAILABLE = 'Card payments are not available right now.'
const UNAVAILABLE_NOW = 'Card payments are temporarily unavailable. Please try again later.'
const UNKNOWN_PACK = 'This pack is not available. Please reload the page and try again.'
const CHECKOUT_FAILED = 'Something went wrong starting your purchase. Please try again.'
const GRANT_FAILED = 'The payment could not be completed. Please try again.'
const NOT_CHARGED = 'Purchase cancelled. You were not charged.'

/** A tab opened in the press that asked for it, to be sent to the payment page once the node names it. */
export interface PaymentTab {
  go(url: string): void
  close(): void
}

export interface ShellTopUpUi {
  /** `opening.pointer`: the dialog opens from a pointer press in the app, so its first focus isn't rung. */
  show(view: CreditsTopUpView, handlers: CreditsTopUpHandlers, opening?: { pointer: boolean }): void
  hide(): void
}

export interface ShellTopUpServices {
  client(signer: () => ShopSigner | null): ShopClient
  packs(client: ShopClient): Promise<CreditPack[]>
  /** The account's whole Credits. */
  balance(account: string, client: ShopClient): Promise<number>
  /** `review`: the top-up still open (`@shop/model/review`), read before the order is created and once it is. */
  checkout(packId: string, client: ShopClient, review: ReviewToken): Promise<CheckoutSession>
  poll(orderId: string, opts: { intervalMs: number; timeoutMs: number }, client: ShopClient): Promise<OrderStatus>
  sleep(ms: number): Promise<void>
  now(): number
}

export interface ShellTopUpDeps {
  /** The login the shell holds and signs with (shell/login.ts), key included. */
  login(): StoredLogin | null
  ui: ShellTopUpUi
  /** To the app frame. */
  post(event: CreditsEvent): void
  /** Opens a tab now, in the buyer's press: one opened after the node's answer would be blocked as a popup. */
  openPayment(): PaymentTab
  /** Whether another dialog (the Shop's, Donate's, Gift's) is up over the app. */
  otherDialogOpen(): boolean
  services?: Partial<ShellTopUpServices>
}

export interface ShellTopUp {
  /** Answers a `credits.*` request from the app frame. */
  request(method: string, params: unknown): Promise<unknown>
  /** Opens the dialog from this page (the purchase dialog's "Buy credits"); false when it can't open now. */
  open(input?: 'pointer' | 'keyboard'): boolean
  /** Whether the dialog is up. */
  dialogOpen(): boolean
}

const LIVE: ShellTopUpServices = {
  client: (signer) => createShopClient(hostApiOptions({ signer })),
  packs: (client) => fetchCreditPacks(client),
  balance: async (account, client) => (await getUsdBalance(account, client)).credits,
  checkout: (packId, client, review) => createPackCheckout(packId, review, client, 'client'),
  poll: (orderId, opts, client) => pollCreditGrant(orderId, opts, client),
  sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  now: () => Date.now()
}

/** Whether the node's payment page may be opened: `https`, or this machine's own stack. */
export function payable(url: string | undefined): url is string {
  if (!url) return false
  try {
    const { protocol, hostname } = new URL(url)
    return protocol === 'https:' || (protocol === 'http:' && (hostname === 'localhost' || hostname === '127.0.0.1'))
  } catch {
    return false
  }
}

/** The pack as the panel may draw it: an `https:` picture only. */
function shownPack(pack: CreditPack): TopUpPack {
  return { id: pack.id, usd: pack.usd, credits: pack.credits, ...(pack.bestValue ? { bestValue: true } : {}), ...(isSafeImageUrl(pack.artUrl) ? { artUrl: pack.artUrl } : {}) }
}

/** What to say when the node would not start the payment, and whether trying again can help. */
function checkoutFailure(e: unknown): { message: string; retry: boolean } {
  const status = isShopApiError(e) ? e.status : null
  if (status === 404) return { message: NOT_AVAILABLE, retry: false }
  if (status === 503) return { message: UNAVAILABLE_NOW, retry: true }
  if (status === 400) return { message: UNKNOWN_PACK, retry: false }
  return { message: CHECKOUT_FAILED, retry: true }
}

/** One opening of the dialog: a late answer for an older one draws nothing. */
interface Session {
  buyer: string
  opening: { pointer: boolean }
  /** A pack is being ordered or its payment watched: BUY starts no second one. */
  buying: boolean
}

export function createShellTopUp(deps: ShellTopUpDeps): ShellTopUp {
  const svc: ShellTopUpServices = { ...LIVE, ...deps.services }
  let session: Session | null = null

  const buyerNow = (): string | null => {
    const login = deps.login()
    if (!login || login.guest || loginExpired(login) || !login.identity.ephemeralIdentity.privateKey) return null
    return rootAddress(login.identity).toLowerCase()
  }
  /** Requests signed by the current login while it is `buyer`'s, never as another account. */
  const client = (buyer: string): ShopClient =>
    svc.client(() => {
      const login = deps.login()
      return login && rootAddress(login.identity).toLowerCase() === buyer ? loginSigner(login) : null
    })

  function capabilities(): CreditsCapabilities {
    const login = deps.login()
    if (!login || loginExpired(login)) return { v: CREDITS_PROTOCOL, available: false, reason: 'signedOut' }
    if (login.guest || buyerNow() == null) return { v: CREDITS_PROTOCOL, available: false, reason: 'guest' }
    return { v: CREDITS_PROTOCOL, available: true }
  }

  const live = (s: Session): boolean => session === s
  const show = (s: Session, view: CreditsTopUpView, handlers: CreditsTopUpHandlers): void => {
    if (live(s)) deps.ui.show(view, handlers, s.opening)
  }
  const close = (s: Session): void => {
    if (!live(s)) return
    session = null
    deps.ui.hide()
  }

  /** The packs and the balance, for the buyer to pick one. */
  async function choose(s: Session): Promise<void> {
    const closing: CreditsTopUpHandlers = { onClose: () => close(s) }
    show(s, { step: 'loading' }, closing)
    const c = client(s.buyer)
    const [packs, balance] = await Promise.all([svc.packs(c).catch(() => null), svc.balance(s.buyer, c).catch(() => null)])
    if (!packs || packs.length === 0) {
      show(s, { step: 'packsFailed' }, { ...closing, onRetry: () => void choose(s) })
      return
    }
    const shown = packs.map(shownPack)
    show(
      s,
      { step: 'packs', packs: shown, balance },
      {
        ...closing,
        onBuy: (id) => {
          const pack = shown.find((p) => p.id === id)
          if (pack) void buy(s, pack)
        }
      }
    )
  }

  const failed = (s: Session, failure: { message: string; retry: boolean }): void =>
    show(s, { step: 'failed', ...failure }, { onClose: () => close(s), ...(failure.retry ? { onRetry: () => void choose(s) } : {}) })

  async function buy(s: Session, pack: TopUpPack): Promise<void> {
    if (s.buying || !live(s)) return
    s.buying = true
    const tab = deps.openPayment()
    try {
      show(s, { step: 'creating', pack }, { onClose: () => close(s) })
      let order: CheckoutSession
      try {
        order = await svc.checkout(pack.id, client(s.buyer), { live: () => live(s) })
      } catch (e) {
        console.warn('[credits] the payment could not start:', e)
        tab.close()
        failed(s, checkoutFailure(e))
        return
      }
      // A node that settles without a payment page (its test mode) names none; any other answer must be openable.
      if (order.url !== undefined && !payable(order.url)) {
        tab.close()
        failed(s, { message: CHECKOUT_FAILED, retry: true })
        return
      }
      // Closed while the page was being asked for: the order stays unpaid, and the node lets it lapse.
      if (!live(s) || order.url === undefined) tab.close()
      else tab.go(order.url)
      if (!live(s)) return
      await watch(s, pack, order)
    } finally {
      s.buying = false
    }
  }

  /** One watch of the order, going on through the node's own failures until its time is up. */
  async function poll(orderId: string, phase: { intervalMs: number; timeoutMs: number }, c: ShopClient): Promise<OrderStatus> {
    const deadline = svc.now() + phase.timeoutMs
    for (;;) {
      try {
        return await svc.poll(orderId, { intervalMs: phase.intervalMs, timeoutMs: Math.max(0, deadline - svc.now()) }, c)
      } catch (e) {
        console.warn('[credits] the order could not be read:', e)
        if (svc.now() >= deadline) return { status: 'pending' }
        await svc.sleep(phase.intervalMs)
      }
    }
  }

  async function watch(s: Session, pack: TopUpPack, order: CheckoutSession): Promise<void> {
    const c = client(s.buyer)
    show(s, { step: 'waiting', pack, ...(order.url ? { url: order.url } : {}) }, { onClose: () => close(s) })
    const unpaid = (status: OrderStatus): boolean => status.status === 'pending' || status.status === 'initiated'
    let status = await poll(order.orderId, WATCH_FIRST, c)
    if (unpaid(status)) status = await poll(order.orderId, WATCH_THEN, c)
    switch (status.status) {
      case 'credited': {
        deps.post({ type: CREDITS_EVENT, v: CREDITS_PROTOCOL, state: 'credited' })
        if (!live(s)) return
        const balance = Number.isFinite(status.newBalance) ? (status.newBalance as number) : await svc.balance(s.buyer, c).catch(() => null)
        show(s, { step: 'credited', credits: status.creditsGranted ?? pack.credits, balance, ...(pack.artUrl ? { artUrl: pack.artUrl } : {}) }, { onClose: () => close(s) })
        return
      }
      case 'abandoned':
      case 'initiated':
        // Nobody paid: the payment page was left, or never finished in the watch's time.
        failed(s, { message: NOT_CHARGED, retry: true })
        return
      case 'pending':
        show(s, { step: 'unsettled', pack }, { onClose: () => close(s) })
        return
      default:
        failed(s, { message: (status.status === 'failed' && status.error) || GRANT_FAILED, retry: true })
    }
  }

  function begin(input?: 'pointer' | 'keyboard'): boolean {
    const buyer = buyerNow()
    if (!buyer || session != null || deps.otherDialogOpen()) return false
    const s: Session = { buyer, opening: { pointer: input === 'pointer' }, buying: false }
    session = s
    void choose(s)
    return true
  }

  return {
    async request(method, params) {
      switch (method) {
        case CREDITS_METHODS.capabilities:
          return capabilities()
        case CREDITS_METHODS.open: {
          const req = parseCreditsOpen(params)
          const caps = capabilities()
          if (!caps.available) throw new ShellError(CREDITS_UNAVAILABLE, `Buy Credits is unavailable (${caps.reason ?? 'unknown'})`)
          if (!begin(req.input)) throw new ShellError(CREDITS_BUSY, 'a dialog is already open')
          return { v: CREDITS_PROTOCOL }
        }
        default:
          throw new Error(`unknown credits method ${method}`)
      }
    },
    open: begin,
    dialogOpen: () => session != null
  }
}
