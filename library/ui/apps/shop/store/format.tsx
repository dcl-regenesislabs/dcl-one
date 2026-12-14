// from: shop@053885fd:app/src/pages/MyStore.tsx (mana, ago, rangeLabel, buyerName),
//       app/src/components/StoreSalesPanel/StoreSalesPanel.tsx (formatDay, formatSpan)
// How the store dashboard writes its figures, dates and people.

import { Fragment, type ReactNode } from 'react'
import { t } from '../../../../shop/discovery/intl'
import type { BucketUnit } from '../../../../shop/market/storeRange'

const LOCALE = 'en-US'

/** MANA wei to a readable figure. Two decimals under ten, none above: a creator reads 0.37 and 1,204. */
export function mana(wei: bigint): string {
  const whole = Number(wei / 10n ** 14n) / 10_000
  return whole >= 10 ? Math.round(whole).toLocaleString(LOCALE) : whole.toFixed(2)
}

/** How long ago, in the largest unit that is at least one. */
export function ago(ms: number, now = Date.now()): string {
  const mins = Math.max(1, Math.round((now - ms) / 60_000))
  if (mins < 60) return t('myStore.agoMinutes', { n: mins })
  const hours = Math.round(mins / 60)
  if (hours < 24) return t('myStore.agoHours', { n: hours })
  return t('myStore.agoDays', { n: Math.round(hours / 24) })
}

/** A custom period as the trigger writes it; the year once when both ends share it. */
export function rangeLabel(from: number, to: number): string {
  const sameYear = new Date(from).getFullYear() === new Date(to).getFullYear()
  const start = new Intl.DateTimeFormat(LOCALE, {
    month: 'short',
    day: 'numeric',
    ...(sameYear ? {} : { year: 'numeric' })
  })
  const end = new Intl.DateTimeFormat(LOCALE, { month: 'short', day: 'numeric', year: 'numeric' })
  return `${start.format(from)} – ${end.format(to)}`
}

const formatters = new Map<string, Intl.DateTimeFormat>()

/** One formatter per shape: the chart's tooltip formats on every pointer move. */
function formatter(options: Intl.DateTimeFormatOptions): Intl.DateTimeFormat {
  const key = JSON.stringify(options)
  let found = formatters.get(key)
  if (!found) {
    found = new Intl.DateTimeFormat(LOCALE, options)
    formatters.set(key, found)
  }
  return found
}

export function formatDay(start: number, unit: BucketUnit, withYear: boolean): string {
  const options: Intl.DateTimeFormatOptions =
    unit === 'month' ? { month: 'short', year: 'numeric' } : { month: 'short', day: 'numeric' }
  if (withYear && unit !== 'month') options.year = 'numeric'
  return formatter(options).format(start)
}

export function formatSpan(from: number, to: number): string {
  const day = formatter({ month: 'short', day: 'numeric', year: 'numeric' })
  return `${day.format(from)} – ${day.format(to)}`
}

export function shortAddress(address: string): string {
  return address.length > 12 ? `${address.slice(0, 6)}...${address.slice(-4)}` : address
}

export function capitalizeFirst(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}

/** A buyer or owner by profile name, or their shortened address when they have none. */
export function personName(address: string, name?: string | null): string {
  return name ? capitalizeFirst(name) : shortAddress(address)
}

/**
 * A message whose text marks parts up as `<tag>…</tag>`, each part drawn by the renderer of that tag.
 */
export function tRich(
  key: string,
  vars: Record<string, string | number>,
  tags: Record<string, (chunk: ReactNode) => ReactNode>
): ReactNode {
  const text = t(key, vars)
  const out: ReactNode[] = []
  const re = /<(\w+)>(.*?)<\/\1>/g
  let last = 0
  let index = 0
  for (const match of text.matchAll(re)) {
    const at = match.index ?? 0
    if (at > last) out.push(text.slice(last, at))
    const render = tags[match[1]!]
    out.push(<Fragment key={index++}>{render ? render(match[2]) : match[2]}</Fragment>)
    last = at + match[0].length
  }
  if (last < text.length) out.push(text.slice(last))
  return out
}
