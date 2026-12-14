// The one thing a rewritten bundle is given: the cooperative `Engine` of the @dcl/ecs in
// dcl-one-wasm-container/library/js-sdk-toolchain, in place of the bundle's own.
//
// Imported from `src/engine` and not from the package's index: the index makes the package's
// global `engine` (and its input, pointer, tween systems) as a side effect, and a rewritten
// bundle must end with one engine, the one its own code asked for.
//
// The cooperative engine takes a host's native core from the transport that brings one
// (`Transport.core`, read in `addTransport`). The cooperative @dcl/sdk puts it there; a stock
// @dcl/sdk makes a renderer transport without one, so it is put there here: on the first
// transport of type 'renderer' that has none, from what `core()` answers
// (`require('~system/EngineApi').ecs` in the rewritten bundle, undefined on a host without a
// core, where the engine then runs as the cooperative SDK does without one).
import { Engine as CooperativeEngine } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/engine/index'
import { componentNumberFromName } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/components/component-number'
// The tween system of the same @dcl/ecs, in place of the bundle's own where that is the one this
// was made from (scene_rewrite/src/core.rs says which). It asks the engine's components for the
// core itself, so it is given nothing but the engine.
export { createTweenSystem } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/systems/tween'
// The input system and the pointer-event system of the same @dcl/ecs, likewise, and only as a
// pair: this pointer-event system asks its input system what no other SDK's input system answers.
export { createInputSystem } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/engine/input'
export { createPointerEventsSystem } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/systems/events'
// The renderer of the cooperative @dcl/react-ecs for a host whose core renders the user interface,
// in place of the bundle's own adapter of React (`createReconciler` below).
import { createNativeRenderer } from '../../../../../library/js-sdk-toolchain/packages/@dcl/react-ecs/src/reconciler/native'
import * as components from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/components'
import { startAfter } from './composite-entities'
// What a bundle's copy of cannon-es calls where the rewrite replaced a method of it.
export * as cannon from './cannon'
import type { Entity } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/engine/entity'
import type { IEngine, IEngineOptions } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/engine/types'
import type { NativeCore, Transport } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/systems/crdt/types'
import type { PointerEventsSystem } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/systems/events'

// how many engines were made here, and how many of them were handed a core: for a test to tell
export const made = { engines: 0, withCore: 0 }

/**
 * The core as the engine is to see it: the same, but for the components named in `sdkWrites`,
 * whose stores it keeps and whose values it does not write. Those stay the bundle's own
 * encoder's to write, as a scene's own components are (`NativeStore.take` with no `kind`).
 *
 * That is for components whose values the bundle's SDK makes in a way the core writes as other
 * bytes than that SDK's encoder does: see scene_rewrite/src/core.rs for which, and why.
 */
function leavingToTheSdk(core: NativeCore, sdkWrites: string[]): NativeCore {
  const store = core.store
  if (!store || sdkWrites.length === 0) return core
  const left = new Set(sdkWrites.map(componentNumberFromName))
  return {
    ...core,
    store: {
      ...store,
      take: (componentId, kind, data, dirty, definition, copy) =>
        store.take(componentId, left.has(componentId) ? undefined : kind, data, dirty, definition, copy)
    }
  }
}

/**
 * What a rewritten bundle says of itself, for the library to act on. The rewrite writes it
 * into the bundle; it is where one core is to be told what varies from bundle to bundle.
 */
export type Config = {
  /**
   * The last entity the scene's composites use (the SDK build's DCL_MAX_COMPOSITE_ENTITY, read
   * out of the bundle): the scene's own entities are numbered after it. 0 or left out: none.
   */
  maxCompositeEntity?: number
  /**
   * The bundle's SDK sent every component a scene took to change, changed or not (SDKs before
   * 7.22.3): the engine is to do the same (`NativeCore.sendTouched`).
   */
  sendTouched?: boolean
  /**
   * The bundle's SDK is the one for scenes with an authoritative server, whose engine takes
   * that server's puts (message type 8) and leaves the rest of what peers send, and the
   * entities they name, to the bundle's own code: the engine is to be that one in everything
   * the two differ in (`BuiltWith.authoritativePuts`), with a core or without.
   */
  authoritativePuts?: boolean
  /** The components the core keeps and the bundle's own encoders still write, by name. */
  writtenByTheBundle?: string[]
}

export function Engine(
  options: IEngineOptions | undefined,
  core: () => NativeCore | undefined,
  config: Config = {}
): IEngine {
  const sdkWrites = config.writtenByTheBundle ?? []
  // the engine's entity container reads it as it is made (`composite-entities.ts`)
  startAfter(config.maxCompositeEntity ?? 0)
  const engine = CooperativeEngine(options, config.authoritativePuts ? { authoritativePuts: true } : undefined)
  made.engines += 1
  const addTransport = engine.addTransport
  engine.addTransport = (transport: Transport) => {
    // The engine takes a message for an entity the renderer reserves only from a transport
    // that says it may change those. The cooperative @dcl/sdk's transport to the renderer says
    // so, and so does that of the SDK for an authoritative server; any other stock SDK's does
    // not know to, and is known here by its type, as it is for the core below.
    if (transport.type === 'renderer' && transport.allowReservedEntities === undefined) {
      transport.allowReservedEntities = true
    }
    if (transport.type === 'renderer' && transport.core === undefined) {
      let offered: NativeCore | undefined
      try {
        offered = core()
      } catch {
        offered = undefined
      }
      if (offered) {
        const left = leavingToTheSdk(offered, sdkWrites)
        transport.core = config.sendTouched ? { ...left, sendTouched: true } : left
        made.withCore += 1
      }
    }
    return addTransport(transport)
  }
  return engine
}

/**
 * What a rewritten bundle puts here as it loads, of the React and the react-ecs it carries: the
 * rewrite writes each into the bundle where the bundle defines it (scene_rewrite/src/core.rs).
 */
export const ui: {
  /** its React's internals, where the dispatcher its hooks call is kept */
  react?: { ReactCurrentDispatcher?: { current: unknown } }
  /** its `UiEntity`, `Label`, `Button`, `Input` and `Dropdown`, in that order: those it has */
  components: unknown[]
  /** its `getUiScaleFactor`, when its react-ecs has a scale factor (SDK 7.18.0) */
  scale?: () => number
} = { components: [] }

/** What react-ecs's UI system has of its adapter of React to the engine, in every SDK. */
type Renderer = { update(component: any): unknown; getEntities(): unknown[] }

/** What a rewritten bundle says of its react-ecs. */
export type UiConfig = {
  /**
   * Its viewport units (`vw`, `vh`) are of the canvas divided by the device's pixel ratio (SDKs
   * before 7.26.0).
   */
  canvasByRatio?: boolean
}

/**
 * A bundle's `createReconciler`, with the core rendering the user interface where the host's core
 * has one. `original` is the bundle's own, given `args` as it was: its adapter is made as it
 * always was, and is what renders on a host without such a core.
 *
 * The choice is made at the first render, when the engine has its transports and so its core. The
 * core reads the props of the bundle's own `UiEntity`, `Label`, `Button`, `Input` and `Dropdown`
 * and calls none of them, so those do as the cooperative SDK's do. The bundle's two area
 * components are called, as a scene's own components are.
 *
 * A bundle of the Explorer's own SDK builds gives a third argument where the tree is one
 * rendered to a texture: the entity every entity of the tree is a child of.
 */
export function createReconciler(
  original: (...args: any[]) => Renderer,
  args: ArrayLike<unknown>,
  config: UiConfig = {}
): Renderer {
  const engine = args[0] as IEngine
  const pointerEvents = args[1] as PointerEventsSystem
  const adapter = original(...Array.from(args))
  // What the core's renderer needs that an older adapter did not define, while the engine still
  // takes components. An engine that takes no more is left to the adapter.
  let canvasOf: ReturnType<typeof components.UiCanvasInformation> | undefined
  try {
    components.UiInputBinding(engine)
    canvasOf = components.UiCanvasInformation(engine)
  } catch {
    canvasOf = undefined
  }

  function native(): Renderer | undefined {
    const dispatchers = ui.react?.ReactCurrentDispatcher
    if (!dispatchers || !canvasOf) return undefined
    const UiCanvasInformation = canvasOf
    const scale = ui.scale
    return createNativeRenderer(
      engine,
      pointerEvents,
      {
        dispatchers,
        components: [0, 1, 2, 3, 4, 5, 6].map((at) => (at < 5 ? ui.components[at] : undefined)),
        // the areas (the last eight) are left as they are: nothing the core is handed reads them
        screen(into) {
          const canvas = UiCanvasInformation.getOrNull(engine.RootEntity)
          const by = config.canvasByRatio && canvas ? canvas.devicePixelRatio : 1
          into[0] = scale ? scale() : 1
          into[1] = canvas ? canvas.width / by : NaN
          into[2] = canvas ? canvas.height / by : NaN
        }
      },
      args[2] as Entity | undefined
    )
  }

  let renderer: Renderer | undefined
  return {
    update(component) {
      renderer ??= native() ?? adapter
      return renderer.update(component)
    },
    getEntities: () => (renderer ?? adapter).getEntities()
  }
}
