// Probe a realm's /about before booting the engine there (a ?realm= launch on web): launching
// against an unreachable realm strands the engine in a cryptic login failure. In-world travel needs
// no probe: the engine validates the destination before leaving the current realm.

import { serviceUrl } from '@hud-host'
import { isWorldName } from './trustedRealm'

export type RealmCheck = 'ok' | 'not-found' | 'unreachable'

const TIMEOUT_MS = 4000

export function realmAboutUrl(realm: string): string {
  const base = isWorldName(realm) ? `${serviceUrl('worldsServer')}/world/${realm}` : realm
  return `${base.replace(/\/+$/, '')}/about`
}

export async function checkRealm(realm: string): Promise<RealmCheck> {
  try {
    const r = await fetch(realmAboutUrl(realm), { signal: AbortSignal.timeout(TIMEOUT_MS) })
    // only the status is read: the body is released, not left to hold its connection
    void r.body?.cancel()
    if (r.ok) return 'ok'
    return r.status === 404 ? 'not-found' : 'unreachable'
  } catch {
    return 'unreachable'
  }
}

export function realmCheckMessage(realm: string, result: Exclude<RealmCheck, 'ok'>): string {
  return result === 'not-found' ? `The world "${realm}" doesn't exist.` : `The world "${realm}" isn't reachable right now.`
}
