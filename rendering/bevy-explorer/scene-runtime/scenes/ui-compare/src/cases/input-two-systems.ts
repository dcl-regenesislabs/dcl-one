// More than one input system, and more than one pointer-event system, on the one engine. The SDK
// makes one of each and says not to make more, and the asset packs the Creator Hub adds to a
// scene make their own all the same: each then has a frame and registrations of its own, and
// each hears every result and forgets what it had for an entity that is removed.
//
// A second input system and a second pointer-event system are made as the case starts, and a
// third input system after the sixth tick's systems have run, which takes every result there
// has been for its first frame.
//
// 512 a, 513 b, and 514 c, which both pointer-event systems are registered for when it is
// removed at 8. Both forget it by the next tick: registered again at 10 and at 12, neither
// finds anything of the last time to take out of its `PointerEvents`, which gains two entries
// each time.
//
// 515 d is removed at 14, before the pointer-event systems run, and later in that tick a third
// pointer-event system is made and registered for it. That system runs for the first time in
// the same tick, when d is on its way out and not yet removed, and has to forget d in the next
// one all the same: registered for d again at 16, it finds nothing to take out.
import {
  IInputSystem,
  InputAction,
  PointerEventType,
  PointerEvents,
  createInputSystem,
  createPointerEventsSystem,
  engine,
  inputSystem,
  pointerEventsSystem
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_POINTER_EVENTS, entities, hears } from '../input'

export function inputTwoSystems() {
  const [a, b, c, d] = entities(4)
  const second = createInputSystem(engine)
  const secondPointer = createPointerEventsSystem(engine, second)
  let third: IInputSystem | undefined

  pointerEventsSystem.onPointerDown({ entity: a }, hears('down', a))
  secondPointer.onPointerDown({ entity: a }, hears('down, by the second', a))
  secondPointer.onPointerUp({ entity: b }, hears('up, by the second', b))
  const both = () => {
    const opts = { button: InputAction.IA_POINTER, hoverText: 'c' }
    pointerEventsSystem.onPointerDown({ entity: c, opts }, hears('down', c))
    secondPointer.onPointerUp({ entity: c, opts }, hears('up, by the second', c))
  }
  both()

  engine.addSystem(() => {
    if (clock.t === 14) engine.removeEntity(d)
  }, BEFORE_POINTER_EVENTS)
  let thirdPointer: ReturnType<typeof createPointerEventsSystem> | undefined
  const late = () => {
    const opts = { button: InputAction.IA_POINTER, hoverText: 'd' }
    thirdPointer!.onPointerDown({ entity: d, opts }, hears('down, by the third', d))
    console.log(`t${clock.t} ${d} has ${PointerEvents.get(d).pointerEvents.length}`)
  }

  engine.addSystem(() => {
    if (clock.t === 8) engine.removeEntity(c)
    if (clock.t === 10 || clock.t === 12) {
      both()
      console.log(`t${clock.t} ${c} has ${PointerEvents.get(c).pointerEvents.length}`)
    }
    if (clock.t === 14) {
      // its system is added after this one, and runs later in this tick
      thirdPointer = createPointerEventsSystem(engine, inputSystem)
      late()
    }
    if (clock.t === 16) late()
    if (clock.t === 6) {
      // once this tick's systems are done with: a system added while they run moves them about
      void Promise.resolve().then(() => {
        third = createInputSystem(engine)
      })
    }
    const systems: [string, IInputSystem | undefined][] = [
      ['first', inputSystem],
      ['second', second],
      ['third', third]
    ]
    for (const [name, system] of systems) {
      if (!system) continue
      for (const entity of [a, b]) {
        for (const type of [PointerEventType.PET_DOWN, PointerEventType.PET_UP]) {
          if (system.isTriggered(InputAction.IA_POINTER, type, entity)) {
            console.log(`t${clock.t} the ${name} says ${type} on ${entity}`)
          }
        }
      }
      if (system.isPressed(InputAction.IA_POINTER)) console.log(`t${clock.t} the ${name} says pressed`)
    }
  })
}
