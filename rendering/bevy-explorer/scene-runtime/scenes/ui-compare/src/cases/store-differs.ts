// KNOWN DIFFERENCES between a component whose values the native core keeps and the SDK's own.
// Not compared: `tests/stores.rs` holds each engine to what it says here.
//
// - What kind of object an iterator is. The SDK's `iterator`, `dirtyIterator` and
//   `getEntitiesWith` are generators, and say so when asked what they are. The core's are
//   iterators of its own, with a generator's `next`, `return` and `throw` and nothing else of
//   one.
// - Something that was going through a component when the core arrived. The core takes the
//   component's values as they are at that moment, and the SDK's `Map` of them is no longer
//   the component's: so a loop begun before then goes on through what the component had then,
//   and sees nothing of what comes or goes afterwards. A scene's modules are loaded before the
//   core arrives and its systems run after, so this takes an iterator made as a module loads
//   and kept for later.
// - How `engine.getEntityOrNullByName` gets to the entity. The SDK's goes through
//   `getEntitiesWith`, a row for each entity on the way, and unpacks each with the array's
//   iterator, which a scene can put its own in the place of. The core finds the entity with no
//   rows made, so that iterator is not called.
import { Entity, Name, engine } from '@dcl/sdk/ecs'
import { Early, Own, entities, inner, say } from '../stores'
import { firstBeforeTheCore, fromBeforeTheCore } from './store-before-core'

export function storeDiffers() {
  const [a] = entities(1)
  Own.create(a, { n: 1 })
  const kind = (value: unknown) => Object.prototype.toString.call(value)
  say(`an iterator is ${kind(inner(Own).iterator())}, ${kind(inner(Own).dirtyIterator())}, ${kind(engine.getEntitiesWith(Own))}`)

  // p to t are 60001 to 60005: the component has q, r, the string of s's number and p, in
  // that order, and the iterator was at q as this file's neighbour loaded
  const letter = (entity: Entity) => 'pqrst'[Number(entity) - 60001] ?? String(entity)
  Early.deleteFrom(60003 as Entity)
  Early.create(a, { n: 2 })
  const rest: string[] = []
  for (let step = fromBeforeTheCore.next(); !step.done; step = fromBeforeTheCore.next()) rest.push(letter(step.value[0]))
  say(`begun before the core at ${firstBeforeTheCore}, with r deleted and ${a} added since: ${rest.join(' ')}`)

  // three names, the last of them looked for, with the array's iterator counted meanwhile
  const named = entities(3)
  named.forEach((entity, at) => Name.create(entity, { value: `n${at}` }))
  const unpack = Array.prototype[Symbol.iterator]
  let unpacked = 0
  let last: Entity | null = null
  Array.prototype[Symbol.iterator] = function (this: unknown[]) {
    unpacked += 1
    return unpack.call(this)
  }
  try {
    last = engine.getEntityOrNullByName('n2')
  } finally {
    Array.prototype[Symbol.iterator] = unpack
  }
  say(`a look-up by name reached ${last} with ${unpacked ? 'rows' : 'no rows'} unpacked`)
}
