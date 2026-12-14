// Every query param the entry url may carry, in one place, so a link with anything else can be
// called out instead of silently ignored. Two sources: the engine's web param table (the params a
// LINK may set — launch, destination and the base domain; a `host` param like `editor` is an
// embedding page's to set, never a link's) and this page's own switches — the user-facing ones
// with a line of doc each so the dialog can show what IS accepted, the internal ones just known.

import { AUTH_RETURN_PARAM } from '@explorer-core/features/auth/authReturn'
import { THIRDWEB_GUEST_PARAM } from '@explorer-core/features/auth/guestWalletParam'
import type { AcceptedParam } from '@explorer-core/hostContract'
import { WEB_PARAMS } from '@explorer-core/engine/generated'
import { DEBUG_PANEL_PARAM } from '@explorer-core/lib/debugPanelLauncher'
import { MOCK_SWITCHES } from '@explorer-core/engine/mockSwitches'
import { ANALYTICS_SESSION_PARAM, isAttributionParam } from '@explorer-core/lib/analytics'
import { REALM_HELD_PARAM } from '@explorer-core/lib/trustedRealm'
import { BENCHMARK_PARAMS } from './bootMode'

export type { AcceptedParam } from '@explorer-core/hostContract'

// The page's own user-facing params — read by App / bootMode, never handed to the engine.
const PAGE_PARAMS: Record<string, string> = {
  world: 'A world by name: `world=boedo` is `realm=boedo.dcl.eth`.',
  guest: '`1` skips the sign-in screen with a guest login.',
  fps: '`1` shows the frame-rate overlay (Ctrl/Cmd+Shift+F toggles it).',
  pulseCertificateHash:
    'SHA-256 (hex or base64) of a self-signed Pulse server certificate to trust, for a local or test server named by `pulseServer=` (e.g. `pulseServer=127.0.0.1:7743`).',
  sceneJs:
    'Runs scenes in the browser’s own JavaScript engine, where its debugger can step through one, instead of the scene container.'
}

const WORLD_NAME = /^[a-z0-9-]+$/

/** The realm a link names: `realm`, else `world`, a name under `.dcl.eth` given bare or in full.
 *  Anything else as a world (a url, another ens) is no destination. */
export function entryRealm(q: URLSearchParams): string | null {
  const realm = q.get('realm')
  if (realm != null && realm !== '') return realm
  const world = q.get('world')?.trim().toLowerCase().replace(/\.dcl\.eth$/, '')
  return world != null && WORLD_NAME.test(world) ? `${world}.dcl.eth` : null
}

// Also read by this page, but not a user's to set: forced by the host (native, hud), or debug /
// test switches (mock, showcase, the gate overrides, the mock-bridge fixtures). Accepted without a
// warning, not advertised. The benchmark's switches (BENCHMARK_PARAMS: `autopilot`, and `perfStream`
// with `perfCsv`, see perfStreamPath) are the harness's, honoured on some pages only: App hands
// them to `unrecognisedEntryParams` as host params where they are, and anywhere else a link
// carrying them is told they were ignored.
const INTERNAL_PARAMS = [
  'native',
  'nativeProfileImageBase',
  // the native engine's: it held the world over the launch's realm (lib/launchGate.ts)
  REALM_HELD_PARAM,
  DEBUG_PANEL_PARAM,
  'hud',
  'mock',
  'showcase',
  'gate',
  'nogate',
  // forces the integrated-GPU guide (features/gate/IntegratedGpuGuide.tsx) for a look at it
  'gpuGuide',
  'simerror',
  'simhover',
  // the engine's scene loop scheduling mode (deploy/web/engine/boot.js)
  'sceneLoop',
  // the mock bridge's own switches, the same in both hosts
  ...MOCK_SWITCHES,
  'perm',
  'worldpw',
  ANALYTICS_SESSION_PARAM,
  AUTH_RETURN_PARAM,
  // the shell's choice of guest wallet (features/auth/guest.ts)
  THIRDWEB_GUEST_PARAM,
  // dev only: the scene previews' ports (lib/systemScene.ts, lib/engineLaunch.ts)
  ...(import.meta.env.PROD ? [] : ['bridgePort', 'movementPort'])
]

/** Where the entry url asks the page to stream the engine's log (`?perfStream=/path`), for the
 *  performance harness that serves this page from localhost: a path on this origin and nowhere
 *  else, so a link can't make the page send anything to another site. Null when absent or not one. */
export function perfStreamPath(q: URLSearchParams): string | null {
  const path = q.get('perfStream')
  // one leading slash (`//host` is another origin), no backslash (browsers read it as a slash), no space, query or fragment
  if (path == null || !/^\/(?![/\\])[^\s\\?#]*$/.test(path)) return null
  return path.replace(/\/+$/, '') || null
}

/** What the dialog advertises: every link-settable engine param, then the page's own. Not the
 *  benchmark's switches: no link may set them. */
export function acceptedEntryParams(): AcceptedParam[] {
  const engine = WEB_PARAMS.filter((p) => p.delivery !== 'host' && !BENCHMARK_PARAMS.includes(p.name)).map((p) => ({
    name: p.name,
    doc: p.doc,
    reader: 'engine' as const
  }))
  const page = Object.entries(PAGE_PARAMS).map(([name, doc]) => ({ name, doc, reader: 'page' as const }))
  return [...engine, ...page]
}

/** The entry url's params that nothing reads — ignored, and worth telling the user about.
 *  `hostParams`: params this page is acting on that a link does not advertise (the scene editor's
 *  `editor`, the benchmark's switches where the page honours them). */
export function unrecognisedEntryParams(q: URLSearchParams, hostParams: string[] = []): string[] {
  const accepted = new Set([...acceptedEntryParams().map((p) => p.name), ...INTERNAL_PARAMS, ...hostParams])
  return [...new Set(q.keys())].filter((name) => !accepted.has(name) && !isAttributionParam(name))
}
