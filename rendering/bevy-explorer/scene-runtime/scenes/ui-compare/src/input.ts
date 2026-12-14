// What the input cases share. Their engine is the one in the tests (`tests/input.rs`), which
// sends pointer results at ticks of its choosing; a case registers callbacks and polls, and
// logs whatever it hears with the tick it heard it in, so the logs of two runs agree only if
// the same callbacks were called with the same commands in the same order.
import { Entity, PBPointerEventsResult, engine } from '@dcl/sdk/ecs'
import { clock } from './clock'

/** A callback that logs the command it was called with. */
export function hears(what: string, entity: Entity) {
  return (command: PBPointerEventsResult) => {
    console.log(`t${clock.t} ${what} ${entity} ${JSON.stringify(command)}`)
  }
}

/** Entities numbered from 512, in the order the tests name them. */
export function entities(count: number): Entity[] {
  const made: Entity[] = []
  for (let index = 0; index < count; index++) made.push(engine.addEntity())
  return made
}

/**
 * A priority for a system that has to run before the SDK's own pointer-event system, which has
 * the priority of an ordinary system and was added before any of a scene's.
 */
export const BEFORE_POINTER_EVENTS = 150e3

/** A priority for a system that has to run before the SDK's input system closes its frame. */
export const BEFORE_INPUT = (1 << 20) + 1
