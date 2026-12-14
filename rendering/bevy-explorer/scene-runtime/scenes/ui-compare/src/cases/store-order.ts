// The order a component has its entities in, and the order it has them as changed in, after
// every way a value comes and goes: the first is the order `iterator` and `getEntitiesWith` go
// in, the second the order a tick's messages are sent in. Both are a `Map`'s and a `Set`'s: an
// entity keeps its place when its value is replaced, and one that is deleted and made again
// goes to the end.
//
// Twice over: for a component of the scene's own, which the SDK writes, and for one the engine
// reads (`Billboard`), which the native core writes.
//
// 512 to 519 are a to h. 520 p is the parent of 521 q, which is the parent of 522 r; 523 s is
// beside them.
import { Billboard, Entity, Transform, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, FIRST, Own, attempt, changed, dumped, entities, inner, keys, say, text } from '../stores'

export function storeOrder() {
  const [a, b, c, d, e, f, g, h, p, q, r, s] = entities(12)
  const letters = new Map<Entity, string>([a, b, c, d, e, f, g, h, p, q, r, s].map((entity, at) => [entity, 'abcdefghpqrs'[at]]))

  const kinds: [string, Any, (n: number) => unknown][] = [
    ['own', Own, (n) => ({ n })],
    ['billboard', Billboard, (n) => ({ billboardMode: n })]
  ]

  for (const [kind, component, value] of kinds) {
    const state = (when: string) => {
      const order = Array.from(inner(component).iterator(), ([entity, stored]) => `${letters.get(entity)}${text(stored)}`).join(' ')
      say(`${kind} ${when}: has ${order} | changed ${changed(component)}`)
    }
    engine.addSystem(() => {
      switch (clock.t) {
        case 1:
          for (const [at, entity] of [a, b, c, d, e].entries()) component.create(entity, value(at))
          state('made')
          break
        case 2:
          state('after a tick')
          say(`${kind} deleted ${text(component.deleteFrom(b))}`)
          state('b deleted')
          component.create(b, value(11))
          state('b made again')
          say(`${kind} replaced with ${text(component.createOrReplace(c, value(12)))}`)
          state('c replaced')
          break
        case 3:
          component.getMutable(d)
          component.getOrCreateMutable(f, value(15))
          component.getOrCreateMutable(a, value(99))
          component.getMutableOrNull(e)
          component.getMutableOrNull(g)
          state('d, f, a and e asked for, to change')
          component.entityDeleted(e, true)
          component.entityDeleted(c, false)
          component.entityDeleted(h, true)
          state('e and c told they are deleted')
          break
        case 4:
          say(`${kind} deleted, of an entity with none: ${text(component.deleteFrom(g))}`)
          say(`${kind} deleted with nothing said: ${text((component.deleteFrom as (entity: Entity, mark: boolean) => unknown)(a, false))}`)
          state('a deleted quietly')
          component.create(a, value(21))
          component.createOrReplace(g, value(22))
          component.createOrReplace(d, value(23))
          state('a and g made, d replaced')
          break
        case 5:
          // changed twice, and in an order that is not the order they are had in
          component.getMutable(g)
          component.getMutable(b)
          component.getMutable(g)
          component.createOrReplace(b, value(31))
          state('g and b changed')
          break
        case 6:
          for (const [at, entity] of [p, q, r, s].entries()) component.create(entity, value(40 + at))
          state('p to s made')
          break
        case 7:
          engine.removeEntity(d)
          state('d removed')
          say(`${kind} of d: ${attempt(() => component.get(d))}, ${text(component.getOrNull(d))}, ${component.has(d)}`)
          break
        case 8:
          engine.removeEntityWithChildren(p)
          state('p removed with its children')
          break
        case 9:
          // an entity that is removed can still be given a value, by its number
          component.createOrReplace(q, value(51))
          state('q given a value again')
          break
        case 10:
        case 11:
          state('at rest')
          // everything it has ever sent, which is more entities than it has
          say(`${kind} dumped: ${dumped(component)}`)
          say(`${kind} dumped, of b and of d: ${dumped(component, (entity) => entity === b || entity === d)}`)
          break
      }
    })
  }

  engine.addSystem(() => {
    if (clock.t === 6) {
      Transform.create(p)
      Transform.create(q, { parent: p })
      Transform.create(r, { parent: q })
      Transform.create(s)
    }
    if (clock.t === 9) say(`transforms: ${keys(Transform)}`)
  }, FIRST)
}
