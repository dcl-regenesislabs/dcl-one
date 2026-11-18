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
import { startAfter } from './composite-entities'
import type { IEngine, IEngineOptions } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/engine/types'
import type { NativeCore, Transport } from '../../../../../library/js-sdk-toolchain/packages/@dcl/ecs/src/systems/crdt/types'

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
