// Values a component has before the native core arrives. The core is the engine's from the
// moment the SDK gives the engine its transport, which is as `@dcl/sdk` itself is loaded: after
// a scene's own modules, in a bundle as the SDK's build makes one. So what a scene's module
// does as it loads, it does to components that are still the SDK's own, and when the core
// takes them it has to take what they have: the values in their order, and the changed
// entities in theirs, which is the order the first messages are sent in.
//
// That is what the lines below this comment do, outside any function: they run as this file
// is loaded, which is for every case in the bundle, this one or not. So every case sends these
// few values before its first tick, in both engines alike. They are on entities no case makes
// (60001 to 60005, p to t) and on three components no other case uses.
//
// Three times over: a component of the scene's own; one the engine reads
// (`VisibilityComponent`), which the core then writes as well, and tells the SDK of as it
// does, for the callbacks waiting on it; and another the engine reads (`GltfContainer`), with
// an entity that is a string among the rest. (Not both at once: a callback waiting on a
// component the core writes, with a value under a key that is no number, throws as the tick's
// messages are written, which is the core's and from before it had the values.)
//
//   had, in order: q, r, s, p (p was deleted and made again)
//   changed, in order: q, p, r, s, t (t was made and deleted: only its delete is left)
//
// The order the changed ones are sent in shows in the order the callbacks are called in.
import { Entity, GltfContainer, VisibilityComponent, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Early, attempt, inner, say, text } from '../stores'

const [p, q, r, s, t] = [60001, 60002, 60003, 60004, 60005] as Entity[]
const string = `${s}` as unknown as Entity
const short = (entity: Entity) => (typeof entity === 'string' ? `'${'pqrst'[Number(entity) - 60001]}'` : 'pqrst'[(entity as number) - 60001])
// each: its name, the component, the fourth entity (s, or the string of its number), a value,
// and what its callbacks heard
const early: [string, Any, Entity, (n: number) => unknown, string[] | undefined][] = [
  ['own', Early, string, (n) => ({ n }), []],
  ['visibility', VisibilityComponent, s, (n) => ({ visible: n % 2 === 1 }), []],
  ['gltf', GltfContainer, string, (n) => ({ src: `${n}.glb` }), undefined]
]
for (const [, component, fourth, value, heard] of early) {
  component.create(q, value(2))
  component.create(p, value(1))
  component.create(r, value(3))
  component.create(fourth, value(4))
  component.deleteFrom(p)
  component.create(p, value(5))
  component.create(t, value(6))
  component.deleteFrom(t)
  if (heard) {
    for (const entity of [p, q, r, fourth, t]) component.onChange(entity, (now) => heard.push(`${short(entity)}${text(now)}`))
  }
}
/**
 * Something going through the scene's own component from before the core arrives, one step
 * in: a known difference (`store-differs.ts`).
 */
export const fromBeforeTheCore = inner(Early).iterator()[Symbol.iterator]()
export const firstBeforeTheCore = short(fromBeforeTheCore.next().value[0])
// whether the engine had a core by then: it has not, and V8 never has one
const coreAsLoaded = typeof (VisibilityComponent as { __nativeCore?: () => unknown }).__nativeCore?.()

export function storeBeforeCore() {
  say(`as the bundle loaded, the engine's core was ${coreAsLoaded}`)
  for (const [kind, component, fourth, value, heard] of early) {
    const state = (when: string) => {
      const has = Array.from(inner(component).iterator(), ([entity, stored]) => `${short(entity)}${text(stored)}`).join(' ')
      const marked = Array.from(inner(component).dirtyIterator(), short).join(' ')
      say(`${kind} ${when}: has ${has} | changed ${marked}`)
    }
    engine.addSystem(() => {
      switch (clock.t) {
        case 1:
          state('at first')
          if (heard) say(`${kind} was sent as ${heard.join(' ')}`)
          for (const entity of [p, q, r, s, string, t]) {
            say(`${kind} of ${short(entity)}: ${component.has(entity)} ${text(component.getOrNull(entity))} ${attempt(() => component.get(entity))}`)
          }
          say(`${kind} in a query: ${Array.from(engine.getEntitiesWith(component), ([entity]) => short(entity)).join(' ')}`)
          break
        case 2:
          component.getMutable(q)
          component.deleteFrom(r)
          component.create(r, value(7))
          component.create(t, value(8))
          component.deleteFrom(fourth)
          state('q changed, r made again, t made, the fourth deleted')
          break
        case 3:
          state('at the end')
          if (heard) say(`${kind} was sent as ${heard.join(' ')}`)
          break
      }
    })
  }
}
