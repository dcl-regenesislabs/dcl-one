// Values that come and go, for what the native core keeps of them once they are gone, which
// has to be nothing. Not compared: `tests/stores.rs` reads how many objects the interpreter
// holds as this runs (`__guestProfile` has the guest say, every hundred ticks) and holds that
// to staying where it is.
//
// Every tick, for fifty entities: a value made, replaced, read and taken away again; a query
// and an iterator each begun and left part of the way through; and a value made and taken
// away under a key that is not an entity and has not been seen before, a string and an object,
// which the core has to keep for as long as the value is there or is still to be sent, and no
// longer. Those are on a component the engine reads: the SDK's own record of when it wrote
// what (which it keeps for the components it writes itself, by whatever key it was given)
// would grow with them.
import { Billboard, Entity, PBBillboard, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Own, entities, inner } from '../stores'

export function storeChurn() {
  ;(globalThis as { __guestProfile?: boolean }).__guestProfile = true
  const made = entities(50)
  engine.addSystem(() => {
    for (const [at, entity] of made.entries()) {
      Own.createOrReplace(entity, { n: at })
      Own.createOrReplace(entity, { n: clock.t })
      Billboard.createOrReplace(entity, { billboardMode: clock.t % 7 } as PBBillboard)
      Own.getMutable(entity).n += Own.get(entity).n + (Billboard.getOrNull(entity)?.billboardMode ?? 0)

      const query = engine.getEntitiesWith(Own, Billboard)[Symbol.iterator]()
      query.next()
      const values = inner(Billboard).iterator()[Symbol.iterator]()
      values.next()
      const changed = inner(Own).dirtyIterator()[Symbol.iterator]()
      changed.next()

      const odd = [`a string ${clock.t} ${at}`, { at, tick: clock.t }] as unknown as Entity[]
      for (const key of odd) {
        Billboard.create(key, { billboardMode: 1 } as PBBillboard)
        Billboard.getMutable(key)
        // (read, for the guest that keeps the copy a read makes for as long as the value is there)
        Billboard.get(key)
        Billboard.deleteFrom(key)
      }
      if (clock.t % 2 === 0) {
        Own.deleteFrom(entity)
        Billboard.deleteFrom(entity)
      }
    }
  })
}
