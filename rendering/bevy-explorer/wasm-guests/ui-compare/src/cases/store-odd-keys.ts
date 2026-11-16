// Entities that are not entity numbers, through every accessor. The typings do not allow one
// and JavaScript does, and the SDK keeps a value under whatever it was given, as a `Map` does:
// the string '512' apart from the number, a fraction apart from the whole number it is sent
// as, `undefined`, `null` and NaN each by itself, -0 with 0. A native core that kept its
// values by entity number alone would run them together.
//
// Of a component of the scene's own every such key is tried, and a second one beside it for
// queries. Of one the engine reads (`Billboard`), which the core writes, only those the core
// is known to send as the SDK does: a string, a fraction and `true` (`odd-values-sent.ts` has
// the others).
import { Billboard, Entity, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Other, Own, attempt, changed, entities, inner, keys, named, rows, say, text } from '../stores'

export function storeOddKeys() {
  const [a, b, c] = entities(3)
  const object = {}
  const list = [7]
  // (each is sent as some entity number, which the tests' engine has to take: none is past
  // sixteen bits but those that are plainly a number)
  const odd = [
    `${a}`,
    (b as number) + 0.5,
    undefined,
    null,
    NaN,
    -0,
    -1,
    2 ** 32 + 600,
    true,
    false,
    '',
    ' 513 ',
    '0x201',
    object,
    list,
    Infinity
  ] as unknown as Entity[]
  // never given a value: only asked about
  const strangers = [Symbol('never'), BigInt(a), `${b}`, (c as number) + 0.25, {}, [7], '7', 0, 1e300, -Infinity] as unknown as Entity[]

  const every = (component: Any, entity: Entity) =>
    [
      component.has(entity),
      text(component.getOrNull(entity)),
      attempt(() => component.get(entity)),
      text(component.getMutableOrNull(entity)),
      attempt(() => component.getMutable(entity))
    ].join(' ')

  engine.addSystem(() => {
    switch (clock.t) {
      case 1:
        Own.create(a, { n: 1 })
        Own.create(b, { n: 2 })
        break
      case 2:
        for (const [at, entity] of odd.entries()) Own.create(entity, { n: 10 + at })
        say(`own has ${keys(Own)}`)
        say(`own changed ${changed(Own)}`)
        for (const entity of [a, b, c, ...odd]) say(`own ${named(entity)}: ${every(Own, entity)}`)
        say(`zero: ${Own.has(0 as Entity)} ${text(Own.getOrNull(0 as Entity))}`)
        break
      case 3:
        say(`own changed, after a tick ${changed(Own)}`)
        for (const entity of strangers) {
          const answers = [Own.has(entity), text(Own.getOrNull(entity)), text(Own.getMutableOrNull(entity)), text(Own.deleteFrom(entity))]
          say(`own, a stranger ${named(entity)}: ${answers.join(' ')}`)
        }
        say(`own, a stranger made twice: ${attempt(() => Own.create(odd[0]))} ${attempt(() => Own.create(odd[2]))} ${attempt(() => Own.create(odd[4]))}`)
        say(`own, not there: ${attempt(() => Own.get(strangers[2]))} ${attempt(() => Own.getMutable(strangers[3]))}`)
        say(`own, not there: ${attempt(() => Own.get(strangers[4]))} ${attempt(() => Own.getMutable(strangers[5]))}`)
        break
      case 4:
        // taken away and made again, which is at the end; the number beside each stays
        for (const entity of [odd[0], odd[2], odd[13], odd[5]]) say(`own deleted ${named(entity)}: ${text(Own.deleteFrom(entity))} ${Own.has(entity)}`)
        say(`own has ${keys(Own)} | ${Own.has(a)} ${Own.has(0 as Entity)}`)
        for (const entity of [odd[2], odd[0], odd[13]]) Own.createOrReplace(entity, { n: 40 })
        Own.getOrCreateMutable(0 as Entity, { n: 41 })
        Own.getOrCreateMutable(odd[1]).n = 42
        Own.entityDeleted(odd[3], true)
        say(`own has ${keys(Own)}`)
        say(`own changed ${changed(Own)}`)
        break
      case 5: {
        // beside a second component, in queries
        Other.create(a, { m: 1 })
        Other.create(odd[0], { m: 2 })
        Other.create(odd[4], { m: 3 })
        Other.create(odd[1], { m: 4 })
        Other.create(odd[13], { m: 5 })
        Other.create({} as Entity, { m: 6 })
        Other.create(-0 as Entity, { m: 7 })
        say(`own and other: ${rows(engine.getEntitiesWith(Own, Other))}`)
        say(`other and own: ${rows(engine.getEntitiesWith(Other, Own))}`)
        const kinds = Array.from(engine.getEntitiesWith(Other), ([entity]) => `${typeof entity}${Object.is(entity, -0) ? ' minus' : ''}`)
        say(`other's entities are ${kinds.join(' ')}, the object itself ${Array.from(inner(Other).iterator(), ([entity]) => entity).includes(object as Entity)}`)
        break
      }
      case 6:
        // every one taken away again, and nothing is left of any
        for (const entity of odd) {
          Own.deleteFrom(entity)
          Other.deleteFrom(entity)
        }
        say(`own has ${keys(Own)} | other has ${keys(Other)}`)
        say(`own of the string again: ${every(Own, odd[0])}`)
        break

      // a component the engine reads
      case 7: {
        const some = [odd[0], odd[1], odd[8]]
        Billboard.create(c, { billboardMode: 1 })
        for (const [at, entity] of some.entries()) Billboard.create(entity, { billboardMode: 2 + at })
        say(`billboard has ${keys(Billboard)} | changed ${changed(Billboard)}`)
        for (const entity of [a, b, c, ...some]) say(`billboard ${named(entity)}: ${every(Billboard, entity)}`)
        say(`billboard made twice: ${attempt(() => Billboard.create(odd[0]))}, not there: ${attempt(() => Billboard.get(`${c}` as unknown as Entity))}`)
        break
      }
      case 8:
        say(`billboard, a tick later: has ${keys(Billboard)} | changed ${changed(Billboard)}`)
        Billboard.getMutable(odd[1]).billboardMode = 6 as number
        Billboard.deleteFrom(odd[8])
        say(`billboard ${rows(engine.getEntitiesWith(Billboard))}`)
        break
      case 9:
        Billboard.deleteFrom(odd[0])
        Billboard.deleteFrom(odd[1])
        say(`billboard, at the end: has ${keys(Billboard)} | changed ${changed(Billboard)}`)
        break
    }
  })
}
