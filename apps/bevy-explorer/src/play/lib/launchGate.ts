import { SERVICES, type ServiceDef } from '@explorer-core/engine/generated'
import { BASE_DOMAIN, GATEWAY, derivedServiceUrl, entryServiceUrl, hostBaseDomain, isTrustedBaseDomain, serviceUrl } from './baseDomain'
import { bootMode } from './bootMode'
import { isTrustedSystemScene } from './systemScene'
import { webParam } from '@explorer-core/lib/webParams'
import { gatewayLaunchValue, gatewayLaunchWarning, isTrustedGatewayLaunchValue } from '@explorer-core/lib/gateway'
import type { UntrustedParam } from '@explorer-core/hostContract'
import { launchRealmTrust, REALM_HELD_PARAM, type PendingRealmTrust } from '@explorer-core/lib/trustedRealm'
import { entryRealm } from './entryParams'
import { PAGE_DIR } from './publicUrl'

export type { UntrustedParam }


interface Gate {
  warning: string
  /** The effective value the engine will see, or null when the param is not in play. Read from
   *  the ENTRY url on first use — a later history.replaceState can't retire a warning. */
  read: (native: boolean) => string | null
  isTrusted: (value: string) => boolean
  /** Whether the gate may not offer to stop asking about `value` (lib/launchAllowed.ts): the row
   *  has no value of its own, the Explorer ignores the one it has, or it takes over the session.
   *  Absent: it may. */
  askEveryTime?: (value: string) => boolean
}

// Keyed by the table's param name (checked at module load).
const GATES: Record<string, Gate> = {
  // Substitutes the super-user scene — see lib/systemScene.ts for why that is a session takeover.
  systemScene: {
    warning:
      "Replaces the Explorer's interface with a scene loaded from this address. It can move your avatar, change your profile, and answer permission prompts on your behalf.",
    read: () => bootMode().systemScene,
    isTrusted: isTrustedSystemScene,
    // it replaces the super-user scene: whoever serves this address at a later launch would take
    // the session over unasked, so an answer covers this launch only
    askEveryTime: () => true
  },
  // The HUD consumes this one itself (its own backend urls), so the value is the resolved
  // BASE_DOMAIN — normalised by the engine's rule, or derived from the origin when the param is
  // absent/invalid (both derive to a trusted deployment). Native is exempt: there the shell
  // injects it from the user's own --base-domain flag, not from a link.
  baseDomain: {
    warning:
      'Points every backend service — sign-in, content, comms — at servers under this domain. Whoever runs them would see your session and control what you play.',
    read: (native) => (native ? null : BASE_DOMAIN),
    isTrusted: isTrustedBaseDomain
  },
  // Not read on native. The value is the parsed prefix, or the raw value the parse refuses.
  // Trusted: this page's origin outside Decentraland's domains, or `https://gateway.<base>` of
  // the session's Decentraland deployment (isTrustedGatewayPrefix).
  gateway: {
    warning: gatewayLaunchWarning(GATEWAY),
    read: (native) => (native ? null : gatewayLaunchValue(new URLSearchParams(location.search).get('gateway'), GATEWAY)),
    // a value the parse refused is ignored: continuing allows nothing, so there is nothing to remember
    askEveryTime: () => GATEWAY == null,
    isTrusted: (value) => isTrustedGatewayLaunchValue(value, GATEWAY, BASE_DOMAIN, location.origin)
  },
  // Repoints every scene and asset fetch at one server while everything else looks normal.
  contentServer: {
    warning:
      'Fetches every scene and asset from this server instead of the realm’s own. Whoever runs it decides what you see and what runs.',
    read: () => new URLSearchParams(location.search).get('contentServer'),
    isTrusted: isTrustedContentServer
  },
  // Swaps the textures and models of scenes, wearables and emotes for the ones this server
  // lists. They are trusted by their path on this server and rejected only when they fail to
  // decode: nothing checks them against the original files, so the server decides what scenes
  // and avatars look like. Same rule as the content server.
  bevyVariants: {
    warning:
      'Replaces the textures and models of the scenes you visit and the avatars you see with versions from this server. Whoever runs it decides what they look like.',
    read: () => new URLSearchParams(location.search).get('bevyVariants'),
    // `off` only turns the default (the asset-bundle generator's CDN) off
    isTrusted: (url) => url.trim().toLowerCase() === 'off' || isTrustedContentServer(url)
  }
}

/** A content server under one of Decentraland's own deployments. */
function isTrustedContentServer(url: string): boolean {
  try {
    return hostBaseDomain(new URL(url).hostname) != null
  } catch {
    return false
  }
}
/** A service value — url, or `host[:port]` for an authority service — under one of Decentraland's own deployments. */
function isTrustedServiceUrl(s: ServiceDef, value: string): boolean {
  try {
    const u = new URL(s.value === 'authority' ? `dummy://${value}` : value)
    return hostBaseDomain(u.hostname) != null
  } catch {
    return false
  }
}
// Every per-service override: worse than ?baseDomain= in that it can poison ONE service —
// sign-in, profiles, comms — while everything else looks normal. Same rule as the content server,
// and native is exempt the same way as the base domain (the shell injects the user's own flags).
// Read normalised, like the base domain: a value the HUD discards is never put to the user. A value
// equal to what this deployment derives by itself is no override at all: the engine writes its
// effective options into the address bar, so every reload of a dcl-one deployment outside
// Decentraland's own domains would otherwise stop here on its own urls.
for (const s of SERVICES) {
  GATES[s.name] = {
    warning: `Points the Explorer's "${s.name}" backend service at this server, with everything else looking normal. Whoever runs it would see the requests and choose the answers.`,
    read: (native) => (native ? null : entryServiceUrl(s)),
    isTrusted: (value) => value === derivedServiceUrl(s.name) || isTrustedServiceUrl(s, value)
  }
}
for (const name of Object.keys(GATES)) webParam(name)
// The benchmark's switches (docs/guidelines/benchmark.md: `autopilot`, `perfStream`, `perfCsv`) have
// no entry here, and that is deliberate: there is nothing to approve. A link could never be
// allowed to run an unattended session or stream the log from a visitor's browser, and /play has no
// benchmark run at all, so it ignores the switches on every host: `autopilot` is kept out of the
// engine's launch options (features/engine/EngineHost.tsx) and `perfStream` and `perfCsv` are
// never read. The web explorer's own HUD (source/react-web) honours them on loopback hosts and in
// native only.
// The Pulse certificate pin is a PAGE param (lib/entryParams.ts), not a table one: it makes the
// browser accept a non-CA certificate for the comms server, so whoever holds that certificate and
// the network path could stand in for it. No value is trusted; a developer pinning a local server
// clicks through once.
GATES.pulseCertificateHash = {
  warning:
    'Makes the Explorer accept a self-signed certificate for its comms server. Whoever holds that certificate could stand in for the server and see where players are.',
  read: (native) => (native ? null : new URLSearchParams(location.search).get('pulseCertificateHash')),
  isTrusted: () => false
}
// Another PAGE param: scenes run in the worker's own javascript engine, where the browser's
// debugger can step through one, and not in the scene container that confines them. A developer
// debugging a scene clicks through once; no link is trusted to ask. Read by its presence: it
// takes no value.
GATES.sceneJs = {
  warning:
    'Runs every scene directly in the browser’s JavaScript engine, for debugging one, instead of inside the Explorer’s scene container. Scenes are less tightly confined there.',
  read: (native) => (native || !new URLSearchParams(location.search).has('sceneJs') ? null : 'on'),
  isTrusted: () => false,
  // it takes no value, so remembering it would cover the whole param
  askEveryTime: () => true
}

/** The gated params whose entry-url value this front-end doesn't recognise. Empty = boot. */
export function untrustedLaunchParams({ native }: { native: boolean }): UntrustedParam[] {
  const out: UntrustedParam[] = []
  for (const [name, gate] of Object.entries(GATES)) {
    const value = gate.read(native)
    if (value == null || value === '' || gate.isTrusted(value)) continue
    out.push({ name, value, warning: gate.warning, canRemember: !(gate.askEveryTime?.(value) ?? false) })
  }
  return out
}

// The start-up realm (`realm`, or `world` as a name): the one gate that may need a lookup, so it is
// apart from the table above. The rule is in lib/trustedRealm.ts: world names,
// loopback, Decentraland's named hosts, the session's own base domain and services pass at once;
// anything else is asked of the catalyst server list, and the gate shows it when the list does not
// name it. The list is read only from a catalyst the gate does not ask about itself: with an
// untrusted `baseDomain`, `gateway` or `catalyst` in the link nothing is fetched and the realm is
// shown. `preview` and `editor` do not exempt a realm here: a link can set them. The scene
// editor's own preview realm needs no exemption: the service worker serves it under this page
// (deploy/web/PREVIEW_REALM.md), out of what the editor stored in this browser. On native the
// engine decides whether there is a question at all (its `--preview` and `--editor` are the user's
// own flags): it holds the world and says so with `realmHeld`.
export function untrustedLaunchRealm({ native }: { native: boolean }): PendingRealmTrust | null {
  const q = new URLSearchParams(location.search)
  if (native && q.get(REALM_HELD_PARAM) !== '1') return null
  return launchRealmTrust(entryRealm(q), {
    baseDomain: BASE_DOMAIN,
    customBaseDomain: hostBaseDomain(BASE_DOMAIN) == null,
    serviceUrl,
    ownRealms: [`${PAGE_DIR}preview`],
    untrusted: untrustedLaunchParams({ native })
  })
}
