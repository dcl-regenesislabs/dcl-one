// How react-web launches the web engine (the shared EngineHost reads it through `@hud-host`): every
// launch param the engine's web param table lists, read from the entry url, the services this HUD
// resolved for itself (lib/baseDomain.ts), the ui scene (our bundled bridge scene unless a link
// overrode it), the portables we ship (our bundled movement scene, run unless a link named its
// own), whether the link chose the services that resolve the engine's own worlds, and the
// benchmark's switches where they count.
import type { EngineLaunch } from '@explorer-core/hostContract'
import { AUTOPILOT_PARAMS, launchOptionsFromUrl, type LaunchOptions } from '@explorer-core/lib/webParams'
import { BASE_DOMAIN, GATEWAY, LINK_SERVICES, SERVICE_OVERRIDES } from './baseDomain'
import { benchmarkSwitchesHonoured, bootMode } from './bootMode'
import { perfStreamPath } from './entryParams'
import { PAGE_DIR } from './publicUrl'
import { SYSTEM_SCENE } from './systemScene'

/**
 * What the entry url asks of the engine: its launch options and the benchmark stream (`perfStream`,
 * with `perfCsv` for the CSV). The benchmark's switches count only where `benchmark` says so,
 * which is `benchmarkSwitchesHonoured` (lib/bootMode.ts); anywhere else the engine is told nothing
 * of them: the autopilot's params are left out of the launch options (absent, not `false`) and there
 * is no stream.
 */
export function entryEngineOptions(
  params: URLSearchParams,
  benchmark = benchmarkSwitchesHonoured()
): { launch: LaunchOptions; perfStream: { path: string; csv: boolean } | null } {
  const path = benchmark ? perfStreamPath(params) : null
  return {
    launch: launchOptionsFromUrl(params, benchmark ? [] : AUTOPILOT_PARAMS),
    perfStream: path == null ? null : { path, csv: params.has('perfCsv') }
  }
}

/** The movement scene this package ships (`deploy/web/movement-scene`, exported by the web build),
 *  from the same base as the bridge scene, so the engine runs the scene of its own build. It goes
 *  as `bundledPortables`, a host option no link sets. The engine pins it, in a link's
 *  `?portables=` too, and its own worlds unless the link chose the services that resolve them
 *  (`linkServices`); any other portable a link names is the player's. The dev
 *  server names it only under `?bundled`, and serves it once `pnpm --dir ../movement-scene run
 *  export-web` has written it (vite.config.ts): without the export the engine gives it up and the
 *  player stands still. Without `?bundled` the engine keeps its own default, the scene's world. */
export const MOVEMENT_SCENE: string | undefined =
  import.meta.env.PROD || new URLSearchParams(location.search).has('bundled')
    ? new URL('movement-scene/static/MovementScene', new URL(import.meta.env.BASE_URL, PAGE_DIR)).href
    : undefined

/** This host's engine runs without a bridge session of its own. */
export function seedBridgeSession(): void {}

export function engineLaunch(params: URLSearchParams): EngineLaunch {
  const { launch, perfStream } = entryEngineOptions(params)
  return {
    options: {
      ...launch,
      bundledPortables: MOVEMENT_SCENE,
      ...SERVICE_OVERRIDES,
      ...(LINK_SERVICES ? { linkServices: true } : {}),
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
