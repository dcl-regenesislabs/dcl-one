// A value with a getter that calls back into the components. A getter runs wherever a value's
// fields are read: as `get` and `getEntitiesWith` copy it, and as it is written out at the end
// of a tick. With the values in a native core, that is the core being called while it is in
// the middle of something of its own, and it has to do what the SDK's own code does:
//
// - an entity a getter marks as changed while the changed ones are being written is written
//   in the same pass, if the pass has not been by it already (b's billboard, which is in what
//   the tick sends, and h's value, of the scene's own component, by the callback waiting on
//   it);
// - a value a getter takes away while a query is making a row is missed by the row, with the
//   error the SDK's `get` throws, and the query is over;
// - a query asked for its next row by a getter of the row it is making refuses.
//
// A getter is read a different number of times by the SDK's protobuf writer and by the
// core's, so nothing a getter does here adds up: it sets what it sets to the tick's number.
// And no getter here changes a component other than its own as it is written out: the core
// writes its components after the SDK has written the rest, where the SDK alone writes them
// all in the order they were defined in, so which tick such a change is sent in already
// differed before the core had the values.
//
// `Billboard` keeps the object it is given and is written by the core. `Kept` is the scene's
// own, with a schema that keeps the object too, and is written by the SDK.
//
// 512 a  a billboard whose mode is a getter: it changes b's and reads c's
// 513 b, 514 c, 515 d  plain billboards
// 516 e  kept, with a getter that takes e's billboard away when it is armed
// 517 f  kept, with a getter that asks the running query for its next row
// 518 g  kept, with a getter that changes h's, and goes through a query of a third component
// 519 h  kept, plain
import { Billboard, PBBillboard, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Kept, Own, attempt, changed, entities, keys, rows, say, text } from '../stores'

export function storeGetter() {
  const Plain = Own
  const [a, b, c, d, e, f, g, h] = entities(8)
  let armed = false
  let running: Iterator<unknown> | undefined
  let refused = ''
  let throws = false

  engine.addSystem(() => {
    switch (clock.t) {
      case 1:
        for (const entity of [b, c, d]) Billboard.create(entity, { billboardMode: 1 })
        Billboard.create(a, {
          get billboardMode() {
            if (throws) throw new Error('from a getter')
            Billboard.getMutable(b).billboardMode = clock.t
            return Billboard.has(c) ? Billboard.get(c).billboardMode! + 1 : 9
          }
        } as PBBillboard)
        Kept.create(e, {
          get n() {
            if (armed) Billboard.deleteFrom(e)
            return 1
          }
        })
        Kept.create(f, {
          get n() {
            if (running) {
              const asked = running
              running = undefined
              refused = attempt(() => asked.next())
            }
            return 2
          }
        })
        Kept.create(g, {
          get n() {
            Kept.getMutable(h).n = clock.t
            let plain = 0
            for (const [entity, value] of engine.getEntitiesWith(Plain)) if (Plain.has(entity)) plain += value.n
            return plain
          }
        })
        Kept.create(h, { n: 0 })
        // called as h's value is written, which is not sent anywhere: it is the scene's own
        Kept.onChange(h, (value) => say(`h was written: ${text(value)}`))
        for (const [at, entity] of [a, c, e].entries()) Plain.create(entity, { n: at + 1 })
        Billboard.create(e, { billboardMode: 1 })
        break

      // as `get` copies it
      case 2:
        say(`a's billboard: ${text(Billboard.get(a))} ${text(Billboard.getOrNull(a))}, b's ${text(Billboard.get(b))} | changed ${changed(Billboard)}`)
        say(`g's: ${text(Kept.get(g))}, h's ${text(Kept.get(h))} | changed ${changed(Kept)}`)
        say(`in a query: ${rows(engine.getEntitiesWith(Billboard))}`)
        break

      // as it is written out: a alone is changed, and its getter changes b
      case 3:
        Billboard.getMutable(a)
        say(`changed before the tick's messages: ${changed(Billboard)}`)
        break
      case 4:
        say(`and after: ${changed(Billboard)}, b's ${text(Billboard.get(b))}`)
        // the same for the component the SDK writes: g alone, whose getter changes h
        Kept.getMutable(g)
        say(`changed before the tick's messages: ${changed(Kept)}`)
        break
      case 5:
        say(`and after: ${changed(Kept)}, h's ${text(Kept.getMutable(h))}`)
        break

      // a getter that takes away what the row is about to read
      case 6: {
        say(`kept and billboard: ${rows(engine.getEntitiesWith(Kept, Billboard))}`)
        armed = true
        const query = engine.getEntitiesWith(Kept, Billboard)[Symbol.iterator]()
        say(`armed: ${attempt(() => query.next())}, then ${text(query.next())}`)
        say(`armed, in a loop: ${attempt(() => rows(engine.getEntitiesWith(Kept, Billboard)))}`)
        armed = false
        say(`billboards: ${keys(Billboard)}`)
        Billboard.create(e, { billboardMode: 1 })
        break
      }

      // a getter that asks the query it is in for more
      case 7: {
        const query = engine.getEntitiesWith(Kept)[Symbol.iterator]()
        running = query
        const seen: string[] = []
        for (let step = query.next(); !step.done; step = query.next()) seen.push(text(step.value))
        say(`asked from inside: ${refused}, and the query went on: ${seen.join(' ')}`)
        break
      }

      // a getter that throws
      case 8: {
        throws = true
        say(`throwing: ${attempt(() => Billboard.get(a))} ${attempt(() => Billboard.getOrNull(a))} ${text(Billboard.getMutable(d))}`)
        const query = engine.getEntitiesWith(Billboard)[Symbol.iterator]()
        say(`throwing, in a query: ${attempt(() => Array.from({ [Symbol.iterator]: () => query }))}, then ${text(query.next())}`)
        // stepped by hand, where nothing closes the query for it: a's row is the fourth, and
        // there is a fifth
        const stepped = engine.getEntitiesWith(Billboard)[Symbol.iterator]()
        const steps = [1, 2, 3, 4].map(() => attempt(() => stepped.next()))
        say(`throwing, stepped by hand: ${steps[3]}, then ${text(stepped.next())}`)
        throws = false
        say(`and not: ${text(Billboard.get(a))}`)
        break
      }
    }
  })
}
