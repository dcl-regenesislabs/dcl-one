// Values the engine sends: a newer one in place of the scene's, one for an entity that had
// none (which goes at the end), one of the same age that wins or loses by its bytes, a
// component taken away, an entity removed, and a value sent for an entity that lost its own.
// For a component of the scene's own, whose arrivals the SDK decides and stores in the core's
// table, and for one the engine reads (`Billboard`), which the core decides. The engine's
// half is in `tests/stores.rs`.
//
// 512 a, 513 b: have both from the first tick. 514 c: has neither until the engine says so.
import { Billboard, engine } from '@dcl/sdk/ecs'
import { clock } from '../clock'
import { Any, Own, changed, dumped, entities, inner, say, text } from '../stores'

export function storeReceived() {
  const [a, b, c] = entities(3)
  const kinds: [string, Any, (n: number) => unknown][] = [
    ['own', Own, (n) => ({ n })],
    ['billboard', Billboard, (n) => ({ billboardMode: n })]
  ]
  for (const [kind, component, value] of kinds) {
    // What the callbacks waiting on the component hear, said a tick later and a component at a
    // time. (The two components' callbacks are not called in the same order in both engines:
    // the SDK alone writes its components in the order they were defined in, and with a core
    // those the SDK writes come first. That was so before the core had the values.)
    const heard: string[] = []
    for (const entity of [a, b, c]) {
      component.onChange(entity, (now) => heard.push(`${entity}${text(now)}`))
    }
    engine.addSystem(() => {
      if (clock.t === 1) {
        component.create(a, value(1))
        component.create(b, value(2))
      }
      // the scene writes too, to a value the engine has replaced
      if (clock.t === 6 && component.has(c)) component.getMutable(c).marked = true
      const has = Array.from(inner(component).iterator(), ([entity, stored]) => `${entity}${text(stored)}`).join(' ')
      const rows = Array.from(engine.getEntitiesWith(component), ([entity]) => entity).join(' ')
      say(`${kind} has ${has} | in a query ${rows} | changed ${changed(component)} | heard ${heard.splice(0).join(' ')}`)
      // what it has sent and been sent, with the timestamp of each
      if (clock.t % 5 === 0) say(`${kind} dumped: ${dumped(component)}`)
    })
  }
}
