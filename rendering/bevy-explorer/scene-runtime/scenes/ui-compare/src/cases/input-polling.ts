// The input system asked about many entities every tick, as a scene with interactive objects
// asks (Genesis Plaza polls each of its objects three times a tick): nearly every answer is
// "nothing", and the ones that are not are logged with the tick they came in.
//
// Every function of `inputSystem` is asked, with and without an entity, with a button named and
// with `IA_ANY`, twice a tick: before the input system has closed the last frame and after.
// Between the two the scene adds results of its own on some ticks, which the SDK takes as it
// takes the engine's: one inside the frame the engine's results made, one behind it, and at the
// end one far ahead of anything the engine will send.
//
// The entities are 512 to 551; 0 is the root, where an engine reports input that is not on
// any entity. The engine's results are in `tests/input.rs`.
import { Entity, InputAction, PointerEventType, PointerEventsResult, engine, inputSystem } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_INPUT, BEFORE_POINTER_EVENTS, entities } from '../input'

const COUNT = 40

const ACTIONS = [
  InputAction.IA_POINTER,
  InputAction.IA_PRIMARY,
  InputAction.IA_SECONDARY,
  InputAction.IA_ANY,
  InputAction.IA_FORWARD,
  InputAction.IA_JUMP,
  InputAction.IA_ACTION_3,
  InputAction.IA_MODIFIER
]

const TYPES = [
  PointerEventType.PET_UP,
  PointerEventType.PET_DOWN,
  PointerEventType.PET_HOVER_ENTER,
  PointerEventType.PET_HOVER_LEAVE,
  PointerEventType.PET_PROXIMITY_ENTER,
  PointerEventType.PET_PROXIMITY_LEAVE
]

export function inputPolling() {
  const polled = [...entities(COUNT), 0 as Entity, undefined as unknown as Entity]
  // `getClick` and `isClicked` are internal to the SDK, and what its pointer events are made of
  const input = inputSystem as typeof inputSystem & {
    isClicked(action: InputAction, entity: Entity): boolean
    getClick(action: InputAction, entity: Entity): unknown
  }

  function poll(when: string) {
    const say = (what: string, answer: unknown) => {
      console.log(`t${clock.t} ${when} ${what} ${JSON.stringify(answer)}`)
    }
    for (const entity of polled) {
      // the plaza's three
      for (const type of [
        PointerEventType.PET_DOWN,
        PointerEventType.PET_HOVER_ENTER,
        PointerEventType.PET_HOVER_LEAVE
      ]) {
        if (inputSystem.isTriggered(InputAction.IA_POINTER, type, entity)) say(`triggered ${type} on ${entity}`, true)
      }
      if (inputSystem.isTriggered(InputAction.IA_ANY, PointerEventType.PET_DOWN, entity)) {
        say(`triggered any down on ${entity}`, true)
      }
      const up = inputSystem.getInputCommand(InputAction.IA_PRIMARY, PointerEventType.PET_UP, entity)
      if (up) say(`command primary up on ${entity}`, up)
      const down = inputSystem.getInputCommand(InputAction.IA_ANY, PointerEventType.PET_DOWN, entity)
      if (down) say(`command any down on ${entity}`, down)
      if (input.isClicked(InputAction.IA_POINTER, entity)) say(`clicked pointer on ${entity}`, true)
      if (input.isClicked(InputAction.IA_ANY, entity)) say(`clicked any on ${entity}`, true)
      const click = input.getClick(InputAction.IA_PRIMARY, entity)
      if (click) say(`click primary on ${entity}`, click)
      const anyClick = input.getClick(InputAction.IA_ANY, entity)
      if (anyClick) say(`click any on ${entity}`, anyClick)
    }
    // on no entity in particular
    for (const action of ACTIONS) {
      for (const type of TYPES) {
        if (inputSystem.isTriggered(action, type)) say(`triggered ${action} ${type}`, true)
        const command = inputSystem.getInputCommand(action, type)
        if (command) say(`command ${action} ${type}`, command)
      }
    }
    const pressed = ACTIONS.filter((action) => inputSystem.isPressed(action))
    if (pressed.length) say('pressed', pressed)
  }

  engine.addSystem(() => poll('early'), BEFORE_INPUT)

  // the scene's own results, after the input system has closed the frame and before the poll
  engine.addSystem(() => {
    const add = (entity: Entity, button: InputAction, state: PointerEventType, timestamp: number) => {
      PointerEventsResult.addValue(entity, {
        button,
        state,
        timestamp,
        tickNumber: clock.t,
        hit: undefined,
        analog: undefined
      })
    }
    switch (clock.t) {
      case 20:
        // the engine's results of this tick are 200 and 205: this one is in their frame
        add(polled[7], InputAction.IA_POINTER, PointerEventType.PET_DOWN, 203)
        // and this one is behind it, and never in any frame
        add(polled[8], InputAction.IA_POINTER, PointerEventType.PET_DOWN, 1)
        break
      case 22:
        // ahead of the frame: not in this one, and in the next
        add(polled[9], InputAction.IA_POINTER, PointerEventType.PET_DOWN, 230)
        add(polled[9], InputAction.IA_POINTER, PointerEventType.PET_UP, 231)
        break
      case 44:
        // far ahead: nothing the engine sends after this is ever in a frame
        add(polled[10], InputAction.IA_PRIMARY, PointerEventType.PET_DOWN, 1000000)
        break
    }
  }, BEFORE_POINTER_EVENTS)

  engine.addSystem(() => poll('late'))
}
