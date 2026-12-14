import type { ComponentDefinition } from '../../engine'
import { ComponentType } from '../../engine/component'
import { NO_UPDATES } from '../../engine/lww-element-set-component-definition'
import type { PreEngine } from '../../engine/types'
import type { NativeCore } from './types'

/**
 * The engine's components as they are gone through each tick, in the engine's order. Nearly
 * all of them are the core's to write and have nothing to tell in a given tick, so what is
 * known of each is kept here, and one of those is passed over without being asked anything.
 */
export type Listed = {
  component: ComponentDefinition<unknown>
  id: number
  growOnly: boolean
  // Whether the core writes it. Undefined until it has been offered the core where it
  // always was (`offered`), and for as long as the answer could still be another.
  written: boolean | undefined
  // the last telling it had something to tell at (`tellPending`)
  told: number
}

/**
 * @internal
 * What a crdt system keeps of the engine's components from tick to tick (`Listed`), for the
 * system in `index.ts` and the one in `authoritative.ts` alike.
 */
export function listedComponents(engine: PreEngine) {
  let listed: Listed[] = []
  let listedById = new Map<number, Listed>()
  let listedVersion = -1
  let tellings = 0

  function components(): Listed[] {
    const version = engine.componentsVersion()
    if (version !== listedVersion) {
      const before = listedById
      listed = []
      listedById = new Map()
      for (const component of engine.componentsIter()) {
        const id = component.componentId
        const kept = before.get(id)
        const entry =
          kept?.component === component
            ? kept
            : {
                component,
                id,
                growOnly: component.componentType === ComponentType.GrowOnlyValueSet,
                written: undefined,
                told: 0
              }
        listed.push(entry)
        listedById.set(id, entry)
      }
      listedVersion = version
    }
    return listed
  }

  // Whether a component has been defined or taken away since the components were listed.
  function changed(): boolean {
    return engine.componentsVersion() !== listedVersion
  }

  /**
   * Something of a scene's ran while the components were gone through and defined a component
   * or took one away (`changed`): the components still to come, as the engine's own iterator
   * would go on to them. `at` is the place in `list` of the one just dealt with, and `reached`
   * is the caller's for one going through, to which those before it are added.
   */
  function remaining(list: Listed[], at: number, reached: Set<ComponentDefinition<unknown>>): Listed[] {
    for (let before = 0; before <= at; before++) reached.add(list[before].component)
    return components().filter((entry) => !reached.has(entry.component))
  }

  /**
   * Offer the component the core, where it has always been offered it, and say whether the
   * core writes it. Once it does, it always does. A core that keeps the stores is offered a
   * component once, so its no is as lasting; any other is asked again each tick, as it was.
   */
  function offered(entry: Listed, core: NativeCore): boolean {
    if (entry.written !== undefined) return entry.written
    const written = !!entry.component.__useNativeCore?.(core)
    if (written || core.store) entry.written = written
    return written
  }

  // Whether the core is known to write the component, without offering it the core.
  function coreWrites(entry: Listed): boolean {
    if (entry.written === undefined && !entry.growOnly && entry.component.__nativeCore?.()) {
      entry.written = true
    }
    return entry.written === true
  }

  /**
   * Ask the core which of the components it writes have anything to tell, and mark those. The
   * answer is the mark, and 0 from a core that cannot say: every component is then asked.
   * It is asked again after anything of a scene's may have run, which can change the answer.
   */
  function tellPending(core: NativeCore, holding: boolean): number {
    if (!core.pending) return 0
    tellings += 1
    for (const id of core.pending(holding)) {
      const entry = listedById.get(id)
      if (entry) entry.told = tellings
    }
    return tellings
  }

  // Whether asking a component the core does not write for its changes ran nothing of a
  // scene's: it said it had none, in a way that needed none of its values looked at.
  function quiet(entry: Listed, updates: Iterable<unknown>): boolean {
    return updates === NO_UPDATES || (entry.growOnly && Array.isArray(updates) && updates.length === 0)
  }

  return { components, changed, remaining, offered, coreWrites, tellPending, quiet }
}
