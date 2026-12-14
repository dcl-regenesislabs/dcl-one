// Which start-up realms the Explorer enters without asking: Decentraland's own hosts, the session's
// own base domain, and the catalysts of the server list. `realm` arrives in a link, so trusting a
// host here drops the question for every player: it must be infrastructure Decentraland runs.
//
// The static part is also the engine's (`common::trusted_realm`), which decides on native whether
// to boot into the realm or hold the world for the gate. Both run every row of
// trustedRealmCases.json.

import type { UntrustedParam } from '../hostContract'
import { DECENTRALAND_DOMAINS, withinDomain } from './gateway'
import { isLoopback } from './loopback'

/** On the native HUD's url: the engine held the world on its default realm, because its static rule
 *  does not trust the realm the launch asked for (`realm=`). The page decides, then travels there.
 *  Only the engine writes it; a web page never reads it. */
export const REALM_HELD_PARAM = 'realmHeld'

/** What the static rule needs to know about the session. */
export interface RealmSession {
  /** The session's base domain. */
  baseDomain: string
  /** Whether the deployment chose that domain itself (native `--base-domain`, a page hosted outside
   *  Decentraland's domains) rather than running on one of Decentraland's. */
  customBaseDomain: boolean
  /** Where this deployment serves its own realms: the base urls of its realm provider, worlds
   *  server and catalyst. A realm at or below one of them is the deployment's own. */
  services: readonly string[]
}

/** The gate's line for an untrusted realm. */
export const REALM_WARNING =
  'Starts you in a realm on this server, which Decentraland does not run. Whoever runs it decides what you see and what runs there, and sees your address and wallet.'

// Production is trusted host by host: one stray subdomain, or one dangling DNS record under the
// domain, would otherwise be a realm switch nobody is asked about. Over https only, as every host
// but loopback: on cleartext whoever sits on the network answers as the host.
const TRUSTED_HOSTS = ['sdk-team-cdn.decentraland.org', 'realm-provider-ea.decentraland.org', 'worlds-content-server.decentraland.org']
// Trusted down to every subdomain, over https only. Covers test deployments minted per run.
const TRUSTED_DOMAINS = ['decentraland.zone']
// Resolves what is not an absolute url, as a fetch would: a scheme-relative `//host` names a host,
// anything else stays on this one.
const NO_HOST = 'base.invalid'
// The services a deployment serves its own realms from, by their names in the engine's service
// table. The engine's rule reads the same three (`common::trusted_realm::is_trusted_for_session`).
// The shared case table passes services explicitly, so it does not pin this list: a change here is
// a change there.
const REALM_SERVICES = ['realmProvider', 'worldsServer', 'catalyst']
// Where a catalyst lists the catalysts of its network.
const SERVER_LIST_PATH = '/lambdas/contracts/servers'
// What a link can move the session's catalyst with: the base domain it is composed from, the
// gateway it is routed through and its own override. Each is a row of the host's launch gate.
const CATALYST_PARAMS = ['baseDomain', 'gateway', 'catalyst']

/** The url a realm names; `'none'` when it names no server (not a url, or a path on this host);
 *  `'unreadable'` when it is written as a url and does not parse, which nothing vouches for. */
function realmUrl(realm: string): URL | 'none' | 'unreadable' {
  try {
    return new URL(realm)
  } catch {
    try {
      const resolved = new URL(realm, `https://${NO_HOST}/`)
      return resolved.hostname === NO_HOST ? 'none' : resolved
    } catch {
      return 'unreadable'
    }
  }
}

/** Whether a realm is a world name and not a url, as the engine tells them apart
 *  (`common::trusted_realm::is_world_name`): a name is looked up on the deployment's own worlds
 *  server. The one test of it in the HUD. */
export function isWorldName(realm: string): boolean {
  return realm.endsWith('.dcl.eth') && !realm.startsWith('https://')
}

/** Whether `url` is `service` or a path below it, on the same scheme, host and port. */
function isUnder(url: URL, service: string): boolean {
  let base: URL
  try {
    base = new URL(service)
  } catch {
    return false
  }
  if (url.origin !== base.origin || (base.protocol !== 'http:' && base.protocol !== 'https:')) return false
  const path = base.pathname.replace(/\/+$/, '')
  return url.pathname === path || url.pathname.startsWith(`${path}/`)
}

/**
 * Whether `realm` needs no question and no lookup: a world name, something that names no server,
 * loopback, over https one of Decentraland's named hosts or a host under its test domain or under
 * the session's own custom base domain, or an address the deployment serves its realms from.
 */
export function isStaticallyTrustedRealm(realm: string, session: RealmSession): boolean {
  if (isWorldName(realm)) return true
  const url = realmUrl(realm)
  if (url === 'none') return true
  if (url === 'unreadable' || (url.protocol !== 'http:' && url.protocol !== 'https:')) return false
  const host = url.hostname
  if (isLoopback(host)) return true
  if (
    url.protocol === 'https:' &&
    (TRUSTED_HOSTS.includes(host) ||
      TRUSTED_DOMAINS.some((domain) => withinDomain(host, domain)) ||
      (session.customBaseDomain && !DECENTRALAND_DOMAINS.includes(session.baseDomain) && withinDomain(host, session.baseDomain)))
  )
    return true
  return session.services.some((service) => isUnder(url, service))
}

const comparable = (url: string): string => url.trim().replace(/\/+$/, '').toLowerCase()

/** Whether `realm` is a `baseUrl` of the catalyst server list (`/lambdas/contracts/servers`),
 *  ignoring case and trailing slashes. A body of another shape lists nothing. */
export function realmInServerList(realm: string, servers: unknown): boolean {
  if (!Array.isArray(servers)) return false
  const asked = comparable(realm)
  return servers.some((server) => {
    const baseUrl = (server as { baseUrl?: unknown } | null)?.baseUrl
    return typeof baseUrl === 'string' && comparable(baseUrl) === asked
  })
}

const TIMEOUT_MS = 4000

/** Reads the server list at `serversUrl` and looks `realm` up in it. No answer in time, or any
 *  failure, is "not listed": the player is asked. */
export async function fetchRealmInServerList(realm: string, serversUrl: string, timeoutMs: number = TIMEOUT_MS): Promise<boolean> {
  try {
    const r = await fetch(serversUrl, { signal: AbortSignal.timeout(timeoutMs) })
    if (!r.ok) {
      void r.body?.cancel()
      return false
    }
    return realmInServerList(realm, await r.json())
  } catch {
    return false
  }
}

/** A start-up realm nothing vouches for yet: the gate's row for it, and the server list's answer. */
export interface PendingRealmTrust {
  param: UntrustedParam
  /** Whether the catalyst server list names the realm. Never rejects. */
  trusted: Promise<boolean>
}

/** What a host knows about its own launch. */
export interface RealmLaunch {
  /** The session's base domain. */
  baseDomain: string
  /** Whether the deployment chose that domain itself (`RealmSession.customBaseDomain`). */
  customBaseDomain: boolean
  /** The host's resolver of a service's base url, by its name in the engine's service table. */
  serviceUrl: (name: string) => string
  /** Addresses this page serves realms of its own from, beyond its services. */
  ownRealms: readonly string[]
  /** The launch gate's other rows: what the entry url carries that the player has not agreed to. */
  untrusted: readonly UntrustedParam[]
}

/**
 * The question a launch's `realm` raises, or null when it raises none: no realm, or one the static
 * rule trusts. The lookup in the session's catalyst server list starts here, once, so the gate
 * waits on one request however often it renders.
 *
 * It starts before the gate shows, so it goes only to a catalyst the player need not be asked
 * about. A link that moves the catalyst (`CATALYST_PARAMS`) to a server the gate lists gets no
 * lookup, and the static rule alone decides: until the player answers, nothing the link chose is
 * contacted.
 */
export function launchRealmTrust(realm: string | null, launch: RealmLaunch): PendingRealmTrust | null {
  const services = [...REALM_SERVICES.map((name) => launch.serviceUrl(name)), ...launch.ownRealms]
  if (realm == null || isStaticallyTrustedRealm(realm, { baseDomain: launch.baseDomain, customBaseDomain: launch.customBaseDomain, services })) return null
  const catalystTrusted = !launch.untrusted.some((param) => CATALYST_PARAMS.includes(param.name))
  return {
    param: { name: 'realm', value: realm, warning: REALM_WARNING, canRemember: true },
    trusted: catalystTrusted ? fetchRealmInServerList(realm, `${launch.serviceUrl('catalyst')}${SERVER_LIST_PATH}`) : Promise.resolve(false)
  }
}
