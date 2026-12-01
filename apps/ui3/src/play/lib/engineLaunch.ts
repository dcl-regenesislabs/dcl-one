// How /play launches the web engine (the shared EngineHost reads it through `@hud-host`): every
// launch param the engine's web param table lists, read from the entry url, the services this HUD
// resolved for itself (lib/baseDomain.ts), the ui scene (our bundled bridge scene unless a link
// overrode it, or the Creator Hub editor's), the portables we ship (our bundled movement scene, run
// unless a link named its own), whether the link chose the services that resolve the engine's own
// worlds, and the pinned engine artifact Sites serves.
import type { EngineLaunch } from '@explorer-core/hostContract'
import { AUTOPILOT_PARAMS, launchOptionsFromUrl } from '@explorer-core/lib/webParams'
import { trackAudioContexts } from './audioUnlock'
import { engineServiceOptions, LINK_SERVICES } from './baseDomain'
import { bootMode } from './bootMode'
import { EDITOR_SCENE, editorSession, isEditorScene } from './editorEmbed'
import { PAGE_DIR } from './publicUrl'
import { SYSTEM_SCENE } from './systemScene'

/** In the scene editor's viewport the session is the editor's, so the editor scene's bus channel
 *  (suffixed by the sandbox) is the one the editor page opens. */
export function seedBridgeSession(): void {
  // Before any module that creates an AudioContext loads: the engine's is born while the sign-in
  // screen is up, and the first gesture, the sign-in or jump-in click, resumes it (audioUnlock.ts).
  trackAudioContexts()
  const editor = editorSession(bootMode().systemScene, location.hash)
  if (editor != null) (window as { __bridgeSession?: string }).__bridgeSession = editor
}

/** The movement scene of the engine artifact Sites serves (/play/movement-scene, beside the bridge
 *  scene), so the engine runs the scene of its own build. It goes as `bundledPortables`, a host
 *  option no link sets. The engine pins it, in a link's `?portables=` too, and its own worlds
 *  unless the link chose the services that resolve them (`linkServices`); any other portable a
 *  link names is the player's. */
export const MOVEMENT_SCENE = new URL('movement-scene/static/MovementScene', PAGE_DIR).href

export function engineLaunch(params: URLSearchParams): EngineLaunch {
  const editor = editorSession(bootMode().systemScene, location.hash)
  // The autopilot's params are never handed over, on any host: /play has no benchmark run, and the
  // keys stay out of the options altogether (not `false`), so an engine that predates them still launches.
  const launch = launchOptionsFromUrl(params, AUTOPILOT_PARAMS)
  return {
    options: {
      ...launch,
      bundledPortables: MOVEMENT_SCENE,
      ...engineServiceOptions(),
      ...(LINK_SERVICES ? { linkServices: true } : {}),
      // the engine takes a bare value for a world name, so the editor scene goes as its full url
      systemScene: (() => {
        const scene = bootMode().systemScene
        return scene == null ? SYSTEM_SCENE : isEditorScene(scene) ? EDITOR_SCENE : scene
      })(),
      // a host option: the engine freezes each scene after its first frame until the editor plays it
      ...(editor != null ? { editor: true } : {})
    },
    // pkg/ fetch base: the pinned engine artifact Sites serves next to this page (/play/engine).
    engineDir: new URL('engine', PAGE_DIR).href
  }
}
