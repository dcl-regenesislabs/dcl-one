// More results in one tick than any player makes: twelve entities given a hundred each by the
// scene, twice. A hundred is all an entity keeps. The first time is before the input system
// runs, so they are in that tick's frame; the second is after it, with timestamps ahead of the
// frame, so they are in the next tick's. Quiet between and after, and then the engine's results
// again (`tests/input.rs`), which have to be heard as before.
//
// 512 to 524; the last gets nothing from the scene.
import { Entity, InputAction, PointerEventType, PointerEventsResult, engine, inputSystem, pointerEventsSystem } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_INPUT, BEFORE_POINTER_EVENTS, entities, hears } from '../input'

export function inputFlood() {
  const made = entities(13)
  for (const entity of made) pointerEventsSystem.onPointerDown({ entity }, hears('down', entity))
  const input = inputSystem as typeof inputSystem & { isClicked(action: InputAction, entity: Entity): boolean }

  function flood(from: number) {
    let timestamp = from
    for (const entity of made.slice(0, 12)) {
      for (let count = 0; count < 100; count++) {
        PointerEventsResult.addValue(entity, {
          button: count % 2 ? InputAction.IA_POINTER : InputAction.IA_PRIMARY,
          state: count % 3 ? PointerEventType.PET_DOWN : PointerEventType.PET_UP,
          timestamp: timestamp++,
          tickNumber: clock.t,
          hit: undefined,
          analog: undefined
        })
      }
    }
  }

  engine.addSystem(() => {
    // clock.t is one behind here: the tick is counted after this system
    if (clock.t + 1 === 4) flood(1000)
  }, BEFORE_INPUT)

  engine.addSystem(() => {
    if (clock.t === 8) flood(10000)
  }, BEFORE_POINTER_EVENTS)

  engine.addSystem(() => {
    for (const entity of made) {
      const answers = [
        inputSystem.isTriggered(InputAction.IA_POINTER, PointerEventType.PET_DOWN, entity),
        inputSystem.isTriggered(InputAction.IA_PRIMARY, PointerEventType.PET_UP, entity),
        inputSystem.isTriggered(InputAction.IA_POINTER, PointerEventType.PET_HOVER_ENTER, entity),
        input.isClicked(InputAction.IA_ANY, entity)
      ]
      if (answers.some((answer) => answer)) console.log(`t${clock.t} ${entity} ${JSON.stringify(answers)}`)
    }
  })
}
