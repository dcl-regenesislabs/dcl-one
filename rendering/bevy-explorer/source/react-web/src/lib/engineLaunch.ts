// How react-web launches the web engine (the shared EngineHost reads it through `@hud-host`): every
// launch param the engine's web param table lists, read from the entry url, the services this HUD
// resolved for itself (lib/baseDomain.ts), the ui scene (our bundled bridge scene unless a link
// overrode it), the portables we ship (our bundled movement scene, run unless a link named its
// own), and the benchmark's switches where they count.
import type { EngineLaunch } from '@explorer-core/hostContract'
import { AUTOPILOT_PARAMS, launchOptionsFromUrl, type LaunchOptions } from '@explorer-core/lib/webParams'
import { BASE_DOMAIN, GATEWAY, SERVICE_OVERRIDES } from './baseDomain'
import { benchmarkSwitchesHonoured, bootMode } from './bootMode'
import { perfStreamPath } from './entryParams'
import { PAGE_DIR } from './publicUrl'
import { devScenePort, SYSTEM_SCENE } from './systemScene'

/**
 * What the entry url asks of the engine: its launch options and the benchmark stream (`perfStream`,
 * with `perfCsv` for the CSV). The benchmark's switches count only where `benchmark` says so,
 * which is `benchmarkSwitchesHonoured` (lib/bootMode.ts); anywhere else the engine is told nothing
 * of them: the autopilot's params are left out of the launch options (absent, not `false`) and there
 * is no stream.
 */
export function entryEngineOptions(
  params: URLSearchParams,
  benchmark = benchmarkSwitchesHonoured(),
  hideHud = bootMode().hideHud
): { launch: LaunchOptions; perfStream: { path: string; csv: boolean } | null } {
  const path = benchmark ? perfStreamPath(params) : null
  const omitted = benchmark ? [] : AUTOPILOT_PARAMS
  return {
    // `bounds` holds the player to a LAND's parcels in the HUD-less embed (`?hud=0`) only: a page with the HUD keeps
    // its lobby, terms and realm changes, which bounds refuse, so it never hands it to the engine
    launch: launchOptionsFromUrl(params, hideHud ? omitted : [...omitted, 'bounds']),
    perfStream: path == null ? null : { path, csv: params.has('perfCsv') }
  }
}

/** The movement scene the engine runs as its default portable. A build names the export this
 *  package ships (`deploy/web/movement-scene`), from the same base as the bridge scene, so the
 *  engine runs the scene of its own build. The dev server names the scene's live preview, which
 *  vite.config.ts starts on :8101 beside the bridge scene's (`?movementPort=` moves it, as
 *  `?bridgePort=` moves the bridge's); there is no switch to the export. It goes as
 *  `bundledPortables`, a host option no link sets: the engine runs it only when the link names no
 *  `?portables=`, and never writes it to the url. */
export const MOVEMENT_SCENE = import.meta.env.PROD
  ? new URL('movement-scene/static/MovementScene', new URL(import.meta.env.BASE_URL, PAGE_DIR)).href
  : `http://localhost:${devScenePort('movementPort', 8101)}`

/** This host's engine runs without a bridge session of its own. */
export function seedBridgeSession(): void {}

export function engineLaunch(params: URLSearchParams): EngineLaunch {
  const { launch, perfStream } = entryEngineOptions(params)
  return {
    options: {
      ...launch,
      bundledPortables: MOVEMENT_SCENE,
      ...SERVICE_OVERRIDES,
      ...(GATEWAY != null ? { gateway: GATEWAY.prefix } : {}),
      baseDomain: BASE_DOMAIN,
      systemScene: bootMode().systemScene ?? SYSTEM_SCENE
    },
    // pkg/ fetch base: the versioned CDN in prod builds (BASE_URL), the served engine dir otherwise.
    engineDir: new URL('engine', new URL(import.meta.env.BASE_URL, PAGE_DIR)).href,
    // The performance harness's browser run: a page switch, handed on by boot.js.
    pageSwitches: () => {
      if (perfStream != null) window.__bevyPerfStream = perfStream
    }
  }
}

declare global {
  interface Window {
    // Where the engine's log (and with `csv` its CSV) is streamed, a same-origin path; boot.js
    // passes it to engine_set_perf_stream and sends the bytes (engine/perf_stream.js).
    __bevyPerfStream?: { path: string; csv: boolean }
  }
}
