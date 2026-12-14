// Results that are not what an engine sends, and questions that are not what the typings allow:
// a scene can add a result of its own with anything in it, and ask about anything. The SDK
// makes something of each, and whatever that is, a host's native core must not change it.
//
// The scene adds the results itself, before the input system runs, one kind every other tick:
// an ordinary one, then a button that is a string, a timestamp that is not a number, one that
// is missing, one that is a string, and an entity that is not a whole number. Each is on an
// entity of its own that gets nothing after it, so no list of results is ever sorted with one
// of these in it (a sort that compares NaN is the interpreter's business, not the SDK's).
//
// 512 a to 517 f, each with a callback for any button.
import { Entity, InputAction, PointerEventType, PointerEventsResult, engine, inputSystem, pointerEventsSystem } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_INPUT, entities, hears } from '../input'

export function inputOddValues() {
  const made = entities(6)
  const [a, b, c, d, e, f] = made
  for (const entity of made) pointerEventsSystem.onPointerDown({ entity }, hears('down', entity))
  const input = inputSystem as typeof inputSystem & { getClick(action: InputAction, entity: Entity): unknown }

  engine.addSystem(() => {
    const add = (entity: Entity, value: Record<string, unknown>) => {
      PointerEventsResult.addValue(entity, { tickNumber: clock.t, hit: undefined, analog: undefined, ...value } as any)
    }
    // clock.t is one behind here: the tick is counted after this system
    switch (clock.t + 1) {
      case 3:
        add(a, { button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN, timestamp: 30 })
        break
      case 5:
        add(b, { button: '0', state: PointerEventType.PET_DOWN, timestamp: 50 })
        break
      case 7:
        add(c, { button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN, timestamp: NaN })
        break
      case 9:
        add(d, { button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN })
        break
      case 11:
        add(e, { button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN, timestamp: '110' })
        break
      case 13:
        add((f + 0.5) as Entity, { button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN, timestamp: 130 })
        break
      case 15:
        // an ordinary one again, after all of those
        add(f, { button: InputAction.IA_PRIMARY, state: PointerEventType.PET_DOWN, timestamp: 150 })
        break
      case 17:
        add(f, { button: InputAction.IA_PRIMARY, state: PointerEventType.PET_UP, timestamp: 170 })
        break
    }
  }, BEFORE_INPUT)

  engine.addSystem(() => {
    const say = (what: string, answer: unknown) => console.log(`t${clock.t} ${what} ${JSON.stringify(answer)}`)
    const down = PointerEventType.PET_DOWN
    for (const entity of [...made, (f + 0.5) as Entity, '512' as unknown as Entity, null as unknown as Entity]) {
      if (inputSystem.isTriggered(InputAction.IA_POINTER, down, entity)) say(`triggered on ${entity}`, true)
      if (inputSystem.isTriggered('0' as unknown as InputAction, down, entity)) say(`triggered "0" on ${entity}`, true)
      if (inputSystem.isTriggered(undefined as unknown as InputAction, down, entity)) say(`triggered nothing on ${entity}`, true)
      if (inputSystem.isTriggered(InputAction.IA_POINTER, '1' as unknown as PointerEventType, entity)) {
        say(`triggered "1" on ${entity}`, true)
      }
      const command = inputSystem.getInputCommand(InputAction.IA_ANY, down, entity)
      if (command) say(`command on ${entity}`, command)
      const named = inputSystem.getInputCommand(NaN as InputAction, down, entity)
      if (named) say(`command NaN on ${entity}`, named)
      const click = input.getClick(InputAction.IA_ANY, entity)
      if (click) say(`click on ${entity}`, click)
    }
    if (inputSystem.isTriggered(InputAction.IA_POINTER, down)) say('triggered', true)
    if (inputSystem.isTriggered(InputAction.IA_ANY, down)) say('triggered any', true)
    if (inputSystem.isPressed(InputAction.IA_POINTER)) say('pressed', true)
    if (inputSystem.isPressed(InputAction.IA_PRIMARY)) say('pressed primary', true)
  })
}
