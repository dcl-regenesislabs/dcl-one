// `get` when the core answers with the copy it made last time (the guest built with
// `reuse-copies`, `js-guest/src/copies.rs`).
//
// `storeReuse` is compared with V8: it says what every `get` answers with and never which
// object that is, so a guest that hands a copy back again has to say what V8 says. Each step
// reads a value, changes it in one way with nothing said to the component (through the
// object the component keeps), and reads it again: a field's value, a field more, a field
// fewer, the same fields in another order, another field of the same count, numbers and
// strings that are equal and not the same, something inside a field, a getter, a value put in
// the place of an equal one, and a getter that takes away, reads or replaces the value it
// belongs to, or leaves a plain field where it was.
//
// `storeReuseDiffers` is NOT compared: it says which object a `get` answers with, which is
// the one thing that differs, and `tests/stores.rs` holds each engine to its own answer.
//
// `Kept` is the scene's own, with a schema that keeps the object it is given; `Billboard`
// keeps it too, and is written by the core.
import { Billboard, Entity, PBBillboard, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Kept, List, attempt, entities, rows, say, text } from '../stores'

const K = Kept as Any

// what a `get` answers with, and what kind of thing it is
function read(component: Any, entity: Entity): string {
  const value = component.get(entity)
  return `${text(value)} [${Object.keys(value).join('+')}]${Object.isFrozen(value) ? '' : ' not frozen'}`
}

export function storeReuse() {
  const [a, b, c, d, e, f, g] = entities(7)
  let value: any, billboard: any, counted: any, early: any
  let asked = 0
  let taking = false
  let asking = false

  engine.addSystem(() => {
    switch (clock.t) {
      case 1:
        value = K.create(a, { n: 1, m: 2 })
        billboard = Billboard.create(a, { billboardMode: 1 })
        early = K.get(a)
        say(`made: ${read(K, a)} | ${read(K, a)} | ${read(Billboard, a)} | ${read(Billboard, a)}`)
        break

      // a field's value, and what an earlier answer says afterwards
      case 2:
        value.n = 5
        billboard.billboardMode = 2
        say(`a value: ${read(K, a)} | ${read(Billboard, a)} | earlier ${text(early)}`)
        value.n = 1
        say(`and back: ${read(K, a)} | ${read(K, a)}`)
        break

      // a field more, and a field fewer
      case 3:
        value.extra = 'x'
        say(`a field more: ${read(K, a)} | ${read(K, a)}`)
        delete value.extra
        say(`a field fewer: ${read(K, a)} | ${read(K, a)}`)
        break

      // the same fields in another order, and another field of the same count
      case 4:
        delete value.n
        value.n = 1
        say(`another order: ${read(K, a)} | ${read(K, a)}`)
        delete value.m
        value.k = 2
        say(`another field: ${read(K, a)}`)
        // where what is read of the missing field and of the new one is the same
        value.k = undefined
        K.get(a)
        delete value.k
        value.j = undefined
        say(`another field, of nothing: ${read(K, a)} ${'j' in K.get(a)} ${'k' in K.get(a)}`)
        break

      // numbers and strings that are equal, and not the same
      case 5: {
        const zero = (entity: Entity) => `${Object.is(K.get(entity).n, -0)}`
        value.n = 0
        say(`zero: ${read(K, a)} ${zero(a)}`)
        value.n = -0
        say(`minus zero: ${read(K, a)} ${zero(a)}`)
        value.n = NaN
        say(`not a number: ${read(K, a)} | ${read(K, a)}`)
        value.n = 1.5
        K.get(a)
        value.n = 3 / 2
        say(`a fraction made twice: ${read(K, a)}`)
        value.j = 'ab'
        K.get(a)
        value.j = ['a', 'b'].join('')
        say(`a string made twice: ${read(K, a)}`)
        value.j = 'abc'
        say(`and another: ${read(K, a)}`)
        break
      }

      // something inside a field: a copy is one level deep, so it is the same thing inside
      case 6: {
        value.inner = { deep: 1 }
        const before = K.get(a)
        value.inner.deep = 2
        say(`inside: ${read(K, a)} | earlier ${text(before)} ${before.inner === value.inner}`)
        value.inner = { deep: 2 }
        say(`an equal thing inside: ${read(K, a)} ${K.get(a).inner === value.inner} | earlier ${before.inner === value.inner}`)
        break
      }

      // a getter: asked once for each `get`, and its answer is what the copy has
      case 7:
        counted = K.create(b, {
          get n() {
            asked += 1
            return asked > 3 ? asked : 7
          }
        })
        say(`a getter: ${read(K, b)} | ${read(K, b)} | ${read(K, b)}, asked ${asked} times`)
        say(`a getter that answers otherwise: ${read(K, b)} | ${read(K, b)}, asked ${asked} times`)
        say(`in a query: ${rows(engine.getEntitiesWith(K))}, asked ${asked} times`)
        break

      // a value in the place of an equal one, one taken away and made again, and one said to
      // have changed that has not
      case 8:
        K.get(a)
        value = K.createOrReplace(a, { n: 1, m: 2 })
        K.get(a)
        K.createOrReplace(a, { n: 1, m: 2 })
        say(`an equal value in its place: ${read(K, a)}`)
        // and values that are laid out as the one before was, with the same values in the
        // same places: under another name, and with a field that a copy leaves out
        K.createOrReplace(a, { p: 1, q: 2 })
        K.get(a)
        K.createOrReplace(a, { p: 1, r: 2 })
        say(`a value of another name in its place: ${read(K, a)}`)
        K.createOrReplace(a, Object.defineProperty({ p: 1 }, 'r', { value: 2, enumerable: false, writable: true, configurable: true }))
        say(`and one with a field left out: ${read(K, a)}`)
        K.deleteFrom(a)
        value = K.create(a, { n: 1, m: 2 })
        say(`taken away and made again: ${read(K, a)}`)
        K.getMutable(a)
        say(`said to have changed: ${read(K, a)}`)
        K.createOrReplace(a, { n: 9 })
        value = K.getMutable(a)
        say(`another value in its place: ${read(K, a)}`)
        break

      // both components in a query, and a change between two of them
      case 9:
        Billboard.createOrReplace(b, { billboardMode: 3 as number })
        say(`a query: ${rows(engine.getEntitiesWith(K, Billboard))}`)
        say(`again: ${rows(engine.getEntitiesWith(K, Billboard))}`)
        value.n = 10
        billboard.billboardMode = 4
        say(`and changed: ${rows(engine.getEntitiesWith(Billboard, K))}`)
        break

      // fields that are not names, fields a copy leaves out, and more fields than are kept
      case 10: {
        const mark = Symbol('mark')
        value[mark] = 'marked'
        Object.defineProperty(value, 'hidden', { value: 1, enumerable: false, writable: true, configurable: true })
        say(`a symbol: ${read(K, a)} ${String(K.get(a)[mark])} ${'hidden' in K.get(a)}`)
        value[mark] = 'again'
        value.hidden = 2
        say(`changed: ${String(K.get(a)[mark])} ${'hidden' in K.get(a)}`)
        const many: Record<string, number> = {}
        for (let at = 0; at < 65; at += 1) many[`f${at}`] = at
        const wide = K.create(c, many)
        say(`sixty-five fields: ${read(K, c)}`)
        wide.f64 = 640
        say(`and changed: ${text(K.get(c).f64)} ${text(K.getOrNull(c).f64)}`)
        // a list is copied by the SDK
        const list = List.create(c, [1, 2])
        List.get(c)
        list.push(3)
        say(`a list: ${text(List.get(c))} ${text(List.get(c))}`)
        break
      }

      // what a scene does to an answer
      case 11: {
        const answer = K.get(a)
        say(`written to: ${attempt(() => (answer.n = 99))} ${attempt(() => (answer.more = 1))} ${attempt(() => delete answer.n)}`)
        say(`and then: ${read(K, a)}`)
        break
      }

      // a getter that takes its own value away as it is read, and one that reads it
      case 12:
        K.create(d, {
          get n() {
            if (taking) K.deleteFrom(d)
            return 4
          }
        })
        K.get(d)
        taking = true
        say(`taken away as it is read: ${read(K, d)} ${K.has(d)} ${attempt(() => K.get(d))}`)
        taking = false
        K.create(d, { n: 5 })
        say(`and made again: ${read(K, d)}`)
        K.create(e, {
          get n(): number {
            if (!asking) return 6
            asking = false
            return K.get(e).n + 1
          }
        })
        K.get(e)
        asking = true
        say(`read as it is read: ${read(K, e)} | ${read(K, e)}`)
        // and one that puts another value in its place
        K.create(f, {
          get n() {
            if (taking) K.createOrReplace(f, { n: 8 })
            return 7
          }
        })
        K.get(f)
        taking = true
        say(`replaced as it is read: ${read(K, f)} | ${read(K, f)}`)
        taking = false
        // and one that leaves a plain field in its own place, of another value than it
        // answers with: what is read is its answer, and what is there afterwards is not
        {
          const lazy: any = {}
          Object.defineProperty(lazy, 'n', {
            enumerable: true,
            configurable: true,
            get() {
              Object.defineProperty(lazy, 'n', { value: 2, enumerable: true, writable: true, configurable: true })
              return 1
            }
          })
          K.create(g, lazy)
          say(`a getter that leaves a field behind it: ${read(K, g)} | ${read(K, g)} | ${read(K, g)}`)
          // a value made so that nothing can change it, which changes how it is kept and not what it is
          Object.freeze(lazy)
          say(`frozen by the scene: ${read(K, g)} | ${read(K, g)} ${attempt(() => (K.getMutable(g).n = 3))}`)
        }
        break

      case 13:
        say(`at the end: ${read(K, a)} | ${read(K, b)} | ${rows(engine.getEntitiesWith(K, Billboard))}, asked ${asked} times`)
        void counted
        break
    }
  })
}

export function storeReuseDiffers() {
  const [a, b] = entities(2)
  const value: any = K.create(a, { n: 1, m: 2 })
  const many: Record<string, number> = {}
  for (let at = 0; at < 65; at += 1) many[`f${at}`] = at
  K.create(b, many)
  List.create(a, [1, 2])
  Billboard.create(a, { billboardMode: 1 } as PBBillboard)

  const first = K.get(a)
  const lines = [
    `asked twice ${first === K.get(a)}`,
    `by getOrNull ${first === K.getOrNull(a)}`,
    `in a query ${first === Array.from(engine.getEntitiesWith(K)).find(([entity]) => entity === a)?.[1]}`,
    `one the core writes ${Billboard.get(a) === Billboard.get(a)}`
  ]
  K.getMutable(a)
  lines.push(`said to have changed ${first === K.get(a)}`)
  K.createOrReplace(a, { n: 1, m: 2 })
  lines.push(`an equal value in its place ${first === K.get(a)}`)
  say(`the same object: ${lines.join(', ')}`)

  const kept: any = K.getMutable(a)
  kept.n = 2
  const changed = K.get(a)
  kept.n = 1
  say(`not the same object: changed ${first === changed}, changed back ${first === K.get(a)}, a list ${List.get(a) === List.get(a)}, sixty-five fields ${K.get(b) === K.get(b)}`)
  void value
}
