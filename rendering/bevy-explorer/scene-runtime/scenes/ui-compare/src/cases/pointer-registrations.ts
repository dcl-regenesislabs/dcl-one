// Registrations that change while results arrive: added, replaced and removed between results,
// by a callback as it is called, and lost with their entity. The ticks here are half of it;
// the other half is the engine's results, in `tests/input.rs` beside each tick below.
//
// The SDK forgets an entity's registrations once the entity is removed, and what is left to
// see of that is the entity's `PointerEvents`: registering the same callback again takes the
// old entry out first only while the registration is remembered. So the entries of the
// removed entities are logged whenever their count changes.
//
// 512 a  513 b  514 c  515 d  516 e  517 f  518 g  519 h  520 i  521 j  522 k  523 l  524 m  525 n
import {
  Entity,
  InputAction,
  InteractionType,
  PBPointerEventsResult,
  PointerEventType,
  PointerEvents,
  PointerEventsResult,
  engine,
  pointerEventsSystem
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { BEFORE_POINTER_EVENTS, entities, hears } from '../input'

export function pointerRegistrations() {
  const [a, b, c, d, e, f, g, h, i, j, k, l, m, n] = entities(14)
  const again = { button: InputAction.IA_POINTER, hoverText: 'again' }

  // a: one callback, then another in its place, then none, then one again
  pointerEventsSystem.onPointerDown({ entity: a, opts: { button: InputAction.IA_POINTER } }, hears('down 1', a))

  // b: a callback that takes itself away as it is called, beside one that stays (and that, told
  // to by the button it hears, adds a result for d)
  pointerEventsSystem.onPointerDown({ entity: b }, (command) => {
    hears('down once', b)(command)
    pointerEventsSystem.removeOnPointerDown(b)
  })
  pointerEventsSystem.onPointerUp({ entity: b }, (command) => {
    hears('up', b)(command)
    if (command.button === InputAction.IA_ACTION_5) {
      // a result of the scene's own, inside the frame, for an entity whose turn is still to come
      PointerEventsResult.addValue(d, { ...command, button: InputAction.IA_POINTER, state: PointerEventType.PET_DOWN, timestamp: command.timestamp + 2 })
    }
  })

  // c: a callback that registers another on its own entity and one on an entity that has none
  pointerEventsSystem.onPointerDown({ entity: c }, (command) => {
    hears('down', c)(command)
    pointerEventsSystem.onPointerUp({ entity: c }, hears('up', c))
    pointerEventsSystem.onPointerDown({ entity: d }, hears('down', d))
  })

  // e, f, g, i, j, l, m, n: registered, and removed in one way or another further down
  for (const entity of [e, f, g, i, j, l, m, n]) {
    pointerEventsSystem.onPointerDown({ entity, opts: again }, hears('down', entity))
  }

  // k: a removal of what was never registered
  pointerEventsSystem.removeOnPointerDown(k)

  // a's last callback removes other entities as it is called, by the button it hears
  function removes(command: PBPointerEventsResult) {
    hears('down 3', a)(command)
    if (command.button === InputAction.IA_ACTION_3) {
      // removed by a callback, with a result of its own waiting in the same tick
      engine.removeEntity(f)
    } else if (command.button === InputAction.IA_ACTION_4) {
      // removed twice over, which is the one way a scene's removal takes effect at once
      engine.removeEntity(g)
      engine.removeEntity(g)
    } else if (command.button === InputAction.IA_ACTION_6) {
      // and so is n, which has no result: its registrations go in this same tick
      engine.removeEntity(n)
      engine.removeEntity(n)
    } else if (command.button === InputAction.IA_WALK) {
      // a registration for e, which was removed long ago: it goes in this same tick too
      pointerEventsSystem.onPointerDown({ entity: e, opts: again }, hears('down again', e))
    }
  }

  // before the SDK looks for callbacks to call
  engine.addSystem(() => {
    switch (clock.t) {
      case 5:
        pointerEventsSystem.onPointerDown({ entity: a, opts: { button: InputAction.IA_PRIMARY } }, hears('down 2', a))
        break
      case 10:
        // in the tick a result for it arrives
        pointerEventsSystem.onPointerDown({ entity: a }, removes)
        break
      case 30:
        // h has had results all along and nobody to hear them
        pointerEventsSystem.onPointerDown({ entity: h }, hears('down', h))
        break
    }
  }, BEFORE_POINTER_EVENTS)

  let entries = ''
  // after it
  engine.addSystem(() => {
    const register = (entity: Entity) => {
      pointerEventsSystem.onPointerDown({ entity, opts: again }, hears('down again', entity))
    }
    switch (clock.t) {
      case 8:
        pointerEventsSystem.removeOnPointerDown(a)
        break
      case 18:
        engine.removeEntity(e)
        break
      case 21:
        register(e)
        break
      case 23:
        // the registration of two ticks ago went with the entity, and this one is found
        register(e)
        register(e)
        break
      case 29:
        register(g)
        break
      case 31:
        register(g)
        break
      case 33:
        // the engine has just removed i
        register(i)
        break
      case 35:
        register(i)
        break
      case 37:
        // the engine has spoken of j's number at a later version, which removes this one
        register(j)
        break
      case 39:
        register(j)
        pointerEventsSystem.removeOnPointerDown(j)
        break
      case 42:
        // the engine has just removed the next version of l's number, and l with it
        register(l)
        // and the scene does the same to m
        engine.removeEntity((m + (1 << 16)) as Entity)
        break
      case 43:
        register(m)
        break
      case 49:
        // a's callback has just registered for e, and that is forgotten already: nothing is
        // taken out of e's entries, which are one more than they were
        pointerEventsSystem.removeOnPointerDown(e)
        console.log(`t${clock.t} ${e} is left ${PointerEvents.get(e).pointerEvents.length}`)
        break
      case 47:
        // a's callback has just removed n. What its registration described is put back by
        // hand, and the registration taken away: with the registration already forgotten,
        // nothing is taken out
        PointerEvents.create(n, {
          pointerEvents: [
            {
              eventType: PointerEventType.PET_DOWN,
              eventInfo: { button: again.button, hoverText: again.hoverText },
              interactionType: InteractionType.CURSOR
            }
          ]
        })
        pointerEventsSystem.removeOnPointerDown(n)
        console.log(`t${clock.t} ${n} is left ${PointerEvents.get(n).pointerEvents.length}`)
        break
    }
    const now = [e, f, g, i, j, l, m, n]
      .map((entity) => `${entity}: ${PointerEvents.getOrNull(entity)?.pointerEvents.length ?? 'none'}`)
      .join(', ')
    if (now !== entries) {
      entries = now
      console.log(`t${clock.t} entries ${now}`)
    }
  })
}
