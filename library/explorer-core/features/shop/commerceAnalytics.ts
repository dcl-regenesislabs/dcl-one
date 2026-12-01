import { track } from '../../lib/analytics'
import { inShell, onShellMessage } from '../../lib/shell'

const SHELL_ANALYTICS = 'bevy-shell:commerce-analytics'

const shellEventFields = {
  credits_topup_opened: ['source'],
  'Shop Started Buy Credits': ['source', 'pack_usd', 'credits', 'provider'],
  'Shop Redirected To Stripe': ['pack_usd', 'credits'],
  'Shop Completed Buy Credits': ['pack_usd', 'credits', 'provider'],
  'Shop Buy Credits Pending': ['step', 'pack_usd'],
  'Shop Buy Credits Failed': ['step', 'error_code', 'pack_usd'],
  'Shop Buy Credits Cancelled': ['pack_usd', 'credits', 'provider', 'mode'],
  credits_topup_retry_clicked: ['pack_usd'],
  credits_topup_packs_load_failed: ['reason'],
  'Shop Started Checkout': ['source', 'checkout_source', 'cart_size', 'has_sufficient_credits'],
  'Shop Buy Credits Prompted': ['from'],
  'Shop Started Purchase': ['payment_type'],
  'Shop Completed Purchase': ['items_count', 'payment_type', 'partial', 'no_crypto_step', 'duration_sec'],
  'Shop Purchase Failed': ['step', 'payment_type', 'cart_size'],
  'Shop Purchase Cancelled': ['stage', 'step', 'cart_size', 'payment_type'],
  credits_purchase_nav_clicked: ['destination', 'stage'],
  credits_purchase_retry_clicked: ['checkout_source'],
  donation_started: [],
  donation_ended: ['outcome', 'success']
} as const

type ShellEvent = keyof typeof shellEventFields
type ShellField = (typeof shellEventFields)[ShellEvent][number]

const labels: Partial<Record<ShellField, readonly string[]>> = {
  source: ['hud', 'checkout', 'cart_checkout', 'in_world'],
  provider: ['stripe'],
  step: ['checkout', 'payment', 'grant', 'poll_timeout', 'purchase'],
  error_code: ['checkout_failed', 'invalid_redirect', 'abandoned', 'initiated', 'grant_failed', 'payment_failed', 'order_missing'],
  mode: ['background_handoff'],
  reason: ['request_failed', 'empty_response'],
  checkout_source: ['cart'],
  from: ['checkout', 'cart_checkout'],
  payment_type: ['credits', 'mana', 'credits_and_mana'],
  stage: ['checkout', 'purchase', 'insufficient_funds', 'success'],
  destination: ['get_credits', 'backpack'],
  outcome: ['sent', 'failed', 'unknown', 'cancelled']
}

function isAggregateField(key: ShellField, value: unknown): boolean {
  if (value === null) return key === 'pack_usd' || key === 'payment_type'
  if (key === 'pack_usd' || key === 'credits' || key === 'items_count' || key === 'cart_size' || key === 'duration_sec') {
    return typeof value === 'number' && Number.isFinite(value) && value >= 0
  }
  const allowed = labels[key]
  if (allowed == null) return typeof value === 'boolean'
  return typeof value === 'string' && (allowed.includes(value) || (key === 'error_code' && /^http_\d{3}$/.test(value)))
}

type ShopDiscoveryEvent =
  | 'shop_section_opened'
  | 'Shop Viewed Page'
  | 'Shop Searched'
  | 'Shop Applied Filter'
  | 'shop_cart_opened'
  | 'Shop Added To Cart'
  | 'Shop Removed From Cart'
  | 'credits_buy_fallback_web'

export type ShellCommerceAnalytics = (account: string, event: ShellEvent, properties: Record<string, unknown>) => void

export function bestEffortCommerceAnalytics(analytics: ShellCommerceAnalytics): ShellCommerceAnalytics {
  return (...receipt) => {
    try {
      analytics(...receipt)
    } catch {
      // Payment and lock handling must continue if telemetry is unavailable.
    }
  }
}

export function trackShop(event: ShopDiscoveryEvent, properties: Record<string, unknown>): void {
  track(event, { ...properties, platform: 'explorer' })
}

export function shellCommerceMessage(account: string, event: ShellEvent, properties: Record<string, unknown>) {
  return { type: SHELL_ANALYTICS, account, event, properties }
}

/** The wallet-owning shell reports outcomes to the signed-in HUD's own analytics session. */
export function listenForShellCommerce(account: string | null): (() => void) | undefined {
  if (!inShell || !account) return
  return onShellMessage(SHELL_ANALYTICS, (message) => {
    if (typeof message.account !== 'string' || message.account.toLowerCase() !== account.toLowerCase()) return
    const { event, properties } = message
    if (typeof event !== 'string' || !Object.hasOwn(shellEventFields, event) || properties == null || typeof properties !== 'object' || Array.isArray(properties)) return
    const name = event as ShellEvent
    const fields: Record<string, unknown> = {}
    for (const key of shellEventFields[name]) {
      const value = (properties as Record<string, unknown>)[key]
      if (isAggregateField(key, value)) fields[key] = value
    }
    track(name, name === 'donation_started' || name === 'donation_ended' ? fields : { ...fields, platform: 'explorer' })
  })
}
