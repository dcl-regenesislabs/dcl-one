// The launch values the player said the gate need not ask about again (features/gate in the HUD):
// exact `name=value` pairs, never a whole param. A pair is added only from the gate, by the
// player ticking its option, and kept with the HUD's other stored values (lib/prefs), so it is as
// protected as they are: nothing a link carries can add one.
//
// The stored values are read once the HUD is about to render, so nothing here runs at module load.

import type { UntrustedParam } from '../hostContract'
import { isLoopback } from './loopback'
import { PREF, getPref, setPref } from './prefs'

/** One remembered launch value: the param's name and the exact value the gate showed. */
export type AllowedLaunchValue = readonly [name: string, value: string]

// The oldest pair drops past this: a list nobody prunes must not grow without bound.
const MAX_PAIRS = 50

const NONE: readonly AllowedLaunchValue[] = []
let pairs: readonly AllowedLaunchValue[] | null = null
const listeners = new Set<() => void>()

const isPair = (entry: unknown): entry is AllowedLaunchValue =>
  Array.isArray(entry) && entry.length === 2 && typeof entry[0] === 'string' && typeof entry[1] === 'string'

/** What is stored now. Anything that is not the list reads as no list. */
function read(): readonly AllowedLaunchValue[] {
  try {
    const stored: unknown = JSON.parse(getPref(PREF.launchAllowed) ?? '[]')
    const list = Array.isArray(stored) ? stored.filter(isPair).slice(-MAX_PAIRS) : NONE
    return list.length > 0 ? list : NONE
  } catch {
    return NONE
  }
}

/** What is stored, read on first use. */
function load(): readonly AllowedLaunchValue[] {
  pairs ??= read()
  return pairs
}

function store(next: readonly AllowedLaunchValue[]): void {
  pairs = next
  setPref(PREF.launchAllowed, JSON.stringify(next))
  listeners.forEach((listener) => listener())
}

const same = (pair: AllowedLaunchValue, name: string, value: string): boolean => pair[0] === name && pair[1] === value

/** The remembered pairs, oldest first. The same array until the list changes. */
export function allowedLaunchValues(): readonly AllowedLaunchValue[] {
  return load()
}

/** Told when the list changes. */
export function subscribeAllowedLaunchValues(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

/**
 * Whether the gate may remember this row: the host allows it (`canRemember`) and its value is not
 * a cleartext address off this machine. Over `http:` or `ws:` whoever sits on the network at a
 * later launch answers as that host, so the exact value would name no one in particular. An
 * `https:` or `wss:` address, a loopback one and a value that is no such address (a bare
 * authority, a domain, a certificate hash) may be remembered.
 */
export function canRememberLaunchValue(param: UntrustedParam): boolean {
  if (param.canRemember !== true) return false
  let url: URL
  try {
    url = new URL(param.value)
  } catch {
    return true
  }
  return (url.protocol !== 'http:' && url.protocol !== 'ws:') || isLoopback(url.hostname)
}

/** Whether the player said not to ask about this exact value of this param. A row the gate may
 *  not remember is asked about whatever is stored. */
export function isLaunchValueAllowed(param: UntrustedParam): boolean {
  return canRememberLaunchValue(param) && load().some((pair) => same(pair, param.name, param.value))
}

/** Remember each of these rows the gate may remember, as the exact value shown. */
export function allowLaunchValues(params: readonly UntrustedParam[]): void {
  // read again: another tab may have changed the list since this page first read it
  const stored = read()
  let next = stored
  for (const param of params) {
    if (!canRememberLaunchValue(param)) continue
    next = [...next.filter((pair) => !same(pair, param.name, param.value)), [param.name, param.value]]
  }
  if (next !== stored) store(next.slice(-MAX_PAIRS))
}

/** Forget every remembered pair: each asks again at its next launch. Always written, since the
 *  list this page read may be older than what another tab stored. */
export function forgetLaunchValues(): void {
  const told = load().length > 0
  pairs = NONE
  setPref(PREF.launchAllowed, '[]')
  if (told) listeners.forEach((listener) => listener())
}

/** Drop what was read from the store: for tests. */
export function resetLaunchAllowed(): void {
  pairs = null
}
