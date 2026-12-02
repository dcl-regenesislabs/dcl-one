import type { EngineLaunch } from '@explorer-core/hostContract'
import { AUTOPILOT_PARAMS, launchOptionsFromUrl } from '@explorer-core/lib/webParams'
import { trackAudioContexts } from './audioUnlock'
import { engineServiceOptions } from './baseDomain'
import { bootMode } from './bootMode'
import { PAGE_DIR } from './publicUrl'
import { SYSTEM_SCENE } from './systemScene'

export function seedBridgeSession(): void {
  trackAudioContexts()
}

/** The movement scene of the engine artifact Sites serves (/play/movement-scene, beside the bridge
 *  scene), so the engine runs the scene of its own build. It goes as `bundledPortables`, a host
 *  option no link sets: the engine runs it only when the link names no `?portables=`, and never
 *  writes it to the url. */
export const MOVEMENT_SCENE = new URL('movement-scene/static/MovementScene', PAGE_DIR).href

export function engineLaunch(params: URLSearchParams): EngineLaunch {
  return {
    options: {
      ...launchOptionsFromUrl(params, AUTOPILOT_PARAMS),
      bundledPortables: MOVEMENT_SCENE,
      ...engineServiceOptions(),
      systemScene: bootMode().systemScene ?? SYSTEM_SCENE
    },
    engineDir: new URL('engine', PAGE_DIR).href
  }
}
