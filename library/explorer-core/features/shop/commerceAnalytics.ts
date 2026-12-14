import { track } from '../../lib/analytics'
import { inShell, onShellMessage } from '../../lib/shell'
import commerceWire from './commerceWire.json'

const SHELL_ANALYTICS = 'bevy-shell:commerce-analytics'

type Event = keyof typeof commerceWire.events
type ShellEvent = { [K in Event]: 'page_only' extends keyof typeof commerceWire.events[K] ? never : K }[Event]
type FieldRule = (typeof commerceWire.fields)[keyof typeof commerceWire.fields]
const fieldRules: Readonly<Record<string, FieldRule>> = commerceWire.fields

function isAggregateField(rule: FieldRule, value: unknown): boolean {
  if (value === null) return 'nullable' in rule && rule.nullable
  if (rule.type === 'number') return typeof value === 'number' && Number.isFinite(value) && value >= 0
  if (rule.type === 'boolean') return typeof value === 'boolean'
  return rule.type === 'label' && 'values' in rule && typeof value === 'string'
    && (rule.values.includes(value) || ('http_code' in rule && rule.http_code && /^http_\d{3}$/.test(value)))
}

// The shell posts across a window boundary with the payer's address for routing.
// Strip order details and validate values from the payment provider before posting.
function aggregateFields(event: ShellEvent, properties: Record<string, unknown>): Record<string, unknown> {
  const fields: Record<string, unknown> = {}
  for (const key of commerceWire.events[event].fields) {
    const value = properties[key]
    const rule = fieldRules[key]
    if (rule && isAggregateField(rule, value)) fields[key] = value
  }
  return fields
}

function isShellEvent(event: unknown): event is ShellEvent {
  return typeof event === 'string' && Object.hasOwn(commerceWire.events, event)
    && !('page_only' in commerceWire.events[event as Event])
}

type ShopDiscoveryEvent =
  | 'shop_section_opened'
  | 'Shop Viewed Page'
  | 'Shop Searched'
  | 'Shop Applied Filter'
  | 'shop_cart_opened'
  | 'Shop Added To Cart'
  | 'Shop Removed From Cart'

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

export function trackCreditsFallback(): void {
  track('credits_buy_fallback_web', { source: 'shop', reason: 'checkout_unavailable', platform: 'explorer' })
}

export function shellCommerceMessage(account: string, event: ShellEvent, properties: Record<string, unknown>) {
  return { type: SHELL_ANALYTICS, account, event, properties: aggregateFields(event, properties) }
}

/** The wallet-owning shell reports outcomes to the signed-in HUD's own analytics session. */
export function listenForShellCommerce(account: string | null): (() => void) | undefined {
  if (!inShell || !account) return
  return onShellMessage(SHELL_ANALYTICS, (message) => {
    if (typeof message.account !== 'string' || message.account.toLowerCase() !== account.toLowerCase()) return
    const { event, properties } = message
    if (!isShellEvent(event) || properties == null || typeof properties !== 'object' || Array.isArray(properties)) return
    const fields = properties as Record<string, unknown>
    track(event, 'omit_platform' in commerceWire.events[event] ? fields : { ...fields, platform: 'explorer' })
  })
}
