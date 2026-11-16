// `engine.getEntitiesWith` of more than one component: of the scene's own, of the engine's,
// of a grow-only one (which the native core has no store for, first and not first), of values
// that are a list and a number; what a row is made of; components changed as the query goes;
// components that are not what the SDK made (a scene's `get`, `has` or `iterator` in place of
// the component's own), which the core has to leave to the SDK's own query; and what is no
// query at all.
//
// 512 a  own                 transform
// 513 b  own other
// 514 c  own other billboard transform list num result
// 515 d  own       billboard
// 516 e  own other billboard transform list num
// 517 f  own                                    result
// 518 g      other
// 519 h            billboard
import {
  Billboard,
  Entity,
  InputAction,
  Name,
  PBPointerEventsResult,
  PointerEventType,
  PointerEventsResult,
  Tags,
  Transform,
  engine
} from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { List, Num, Other, Own, attempt, entities, inner, named, say, text } from '../stores'

/** A query's rows, a set (a grow-only component's value) as how many it holds. */
function rows(query: Iterable<[Entity, ...unknown[]]>): string {
  const value = (part: unknown) => (part instanceof Set ? `set of ${part.size}` : text(part))
  return Array.from(query, ([entity, ...values]) => `${named(entity)}:${values.map(value).join('+')}`).join(' ')
}

export function storeQueries() {
  const [a, b, c, d, e, f, g, h] = entities(8)
  const result = (timestamp: number): PBPointerEventsResult => ({
    button: InputAction.IA_POINTER,
    hit: undefined,
    state: PointerEventType.PET_DOWN,
    timestamp,
    tickNumber: 0
  })
  const query = engine.getEntitiesWith as (...components: unknown[]) => Iterable<[Entity, ...unknown[]]>

  engine.addSystem(() => {
    switch (clock.t) {
      case 1:
        for (const [at, entity] of [a, b, c, d, e, f].entries()) Own.create(entity, { n: at })
        for (const [at, entity] of [g, e, c, b].entries()) Other.create(entity, { m: 10 + at })
        for (const [at, entity] of [h, c, d, e].entries()) Billboard.create(entity, { billboardMode: at })
        for (const entity of [e, a, c]) Transform.create(entity, { position: { x: entity, y: 0, z: 0 } })
        List.create(c, [1, 2])
        List.create(e, [])
        Num.create(e, 5)
        Num.create(c, 0)
        PointerEventsResult.addValue(c, result(1))
        PointerEventsResult.addValue(f, result(2))
        PointerEventsResult.addValue(c, result(3))
        break

      case 2:
        say(`own: ${rows(query(Own))}`)
        say(`own and other: ${rows(query(Own, Other))}`)
        say(`other and own: ${rows(query(Other, Own))}`)
        say(`own, other and billboard: ${rows(query(Own, Other, Billboard))}`)
        say(`billboard, own: ${rows(query(Billboard, Own))}`)
        say(`list and num: ${rows(query(List, Num))}`)
        say(`num and list: ${rows(query(Num, List))}`)
        say(`own twice: ${rows(query(Own, Own))}`)
        say(`own and results: ${rows(query(Own, PointerEventsResult))}`)
        say(`results and own: ${rows(query(PointerEventsResult, Own))}`)
        say(`results: ${rows(query(PointerEventsResult))}`)
        say(`transform and three more: ${Array.from(query(Transform, Own, Billboard, Other), ([entity]) => entity).join(' ')}`)
        say(`nine of them: ${rows(query(Own, Own, Own, Own, Own, Own, Own, Own, Other))}`)
        break

      // what a row is made of
      case 3: {
        const [row, next] = Array.from(query(Own, Billboard, Transform, List, Num))
        const [entity, own, billboard, transform, list, num] = row as [Entity, any, any, any, any, any]
        say(`a row: ${row.length} for ${entity}, and the next for ${next[0]}`)
        say(`its values are copies: ${own !== Own.get(c)} ${own !== Own.getMutable(c)} ${billboard !== Billboard.getMutable(c)}`)
        say(`and frozen: ${Object.isFrozen(own)} ${Object.isFrozen(billboard)} ${Object.isFrozen(transform)} ${Object.isFrozen(list)}`)
        say(`one level deep: ${Object.isFrozen(transform.position)} ${transform.position === Transform.getMutable(c).position}`)
        say(`a list is a list: ${Array.isArray(list)} ${list !== List.getMutable(c)} ${text(list)}, a number a number: ${typeof num} ${num}`)
        say(`written to: ${attempt(() => (own.n = 9))} ${attempt(() => list.push(3))} ${text(Own.get(c))} ${text(List.get(c))}`)
        // what is changed through the value itself is read by the next query
        Own.getMutable(c).n = 42
        List.getMutable(c).push(7)
        Transform.getMutable(c).position.y = 3
        say(`changed and read again: ${rows(query(Own, List, Transform))}`)
        break
      }

      // changed as the query goes
      case 4: {
        const seen: string[] = []
        for (const [entity, own, other] of query(Own, Other) as Iterable<[Entity, any, any]>) {
          seen.push(`${entity}:${own.n}+${other.m}`)
          if (entity === b) {
            Other.deleteFrom(c)
            Other.create(d, { m: 21 })
            Own.create(h, { n: 22 })
            Other.create(h, { m: 23 })
            Own.deleteFrom(e)
            Other.getMutable(h).m = 24
          }
        }
        say(`own and other, changed on the way: ${seen.join(' ')}`)
        Other.deleteFrom(d)
        Other.deleteFrom(h)
        Own.deleteFrom(h)
        Other.create(c, { m: 12 })
        Own.create(e, { n: 4 })
        say(`own and other, put back: ${rows(query(Own, Other))}`)
        break
      }

      // components that are not what the SDK made
      case 5: {
        let calls = 0
        const Counted = {
          ...Own,
          get(entity: Entity) {
            calls += 1
            return { ...Own.get(entity), counted: calls }
          }
        }
        say(`a get of the scene's: ${rows(query(Counted, Other))} | ${rows(query(Other, Counted))}, called ${calls} times`)
        const Hidden = { ...Other, has: (entity: Entity) => entity !== c && Other.has(entity) }
        say(`a has of the scene's: ${rows(query(Own, Hidden))} | first, where it is not asked: ${rows(query(Hidden, Own))}`)
        const Backwards = {
          ...Own,
          *iterator() {
            yield* Array.from(inner(Own).iterator()).reverse()
          }
        }
        say(`an iterator of the scene's: ${rows(query(Backwards, Other))} | not first, where it is not asked: ${rows(query(Other, Backwards))}`)
        const copy = { ...Own }
        say(`a copy of the component: ${rows(query(copy, { ...Other }))}`)
        break
      }

      // what is no query
      case 6: {
        say(`nothing: ${attempt(() => rows(query()))}`)
        const lazy = query(undefined)[Symbol.iterator]()
        say(`not a component: made, then ${attempt(() => lazy.next())}, then ${text(lazy.next())}`)
        say(`not a component, second: ${attempt(() => rows(query(Own, undefined)))}`)
        say(`not a component, second, of none: ${attempt(() => rows(query(Num, undefined)))} ${attempt(() => rows(query(Tags, undefined)))}`)
        say(`an empty object: ${attempt(() => rows(query({})))}, a number: ${attempt(() => rows(query(Own, 5)))}`)
        break
      }

      // the engine's own queries
      case 7:
        Name.create(a, { value: 'first' })
        Name.create(d, { value: 'second' })
        Name.create(e, { value: 'second' })
        Tags.add(b, 'x')
        Tags.add(e, 'x')
        Tags.add(f, 'y')
        Tags.add(e, 'y')
        say(`by name: ${engine.getEntityOrNullByName('second')} ${engine.getEntityOrNullByName('first')} ${engine.getEntityOrNullByName('none')}`)
        say(`by tag: ${Array.from(engine.getEntitiesByTag('x')).join(' ')} | ${Array.from(engine.getEntitiesByTag('y')).join(' ')} | ${Array.from(engine.getEntitiesByTag('z')).join(' ')}`)
        break
    }
  })
}
