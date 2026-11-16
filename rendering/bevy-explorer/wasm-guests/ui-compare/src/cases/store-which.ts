// Which queries the native core answers itself. Not compared: V8 has no core, and what a
// query answers with is compared by every other store case, whoever answers it. This is for
// what those cannot tell: that the core does answer, where it is meant to. A query it wrongly
// left to the SDK would answer the same, only slower.
//
// The core answers a query when every component in it is one whose store it keeps, which is
// every last-write-wins component (whenever it was defined, and whoever writes it), and still
// has the `iterator`, `has` and `get` the SDK made it with.
import {
  Billboard,
  Name,
  PointerEventsResult,
  Tags,
  Transform,
  TweenState,
  UiTransform,
  VisibilityComponent,
  engine
} from '@dcl/sdk/ecs'
import * as EngineApi from '~system/EngineApi'
import { Late, lateAtOnce } from '../late'
import { Early, Kept, List, Maybe, Num, Other, Own, entities, say } from '../stores'

export function storeWhich() {
  const store = (EngineApi as { ecs?: { store?: { query(components: unknown[]): unknown } } }).ecs?.store
  const whose = (...components: unknown[]) => {
    if (!store) return 'there is no core'
    return store.query(components) !== undefined ? 'the core' : 'the sdk'
  }
  // and by the engine's own `getEntitiesWith`: what it hands back is the core's iterator or
  // the SDK's generator
  const core = store ? Object.getPrototypeOf(store.query([Own])) : undefined
  const through = (...components: unknown[]) => {
    const query = (engine.getEntitiesWith as (...components: unknown[]) => object)(...components)
    return Object.getPrototypeOf(query) === core ? 'the core' : 'the sdk'
  }
  const [a] = entities(1)
  Late.create(a, { n: 1 })
  Own.create(a, { n: 2 })

  say(`the scene's own: ${whose(Own)}, two of them: ${whose(Own, Other)}`)
  say(`not objects: ${whose(Num)} ${whose(List)} ${whose(Maybe)}, with a schema of the scene's: ${whose(Kept)}`)
  say(`the engine's: ${whose(Billboard)} ${whose(Transform)} ${whose(TweenState)} ${whose(UiTransform)}`)
  say(`both: ${whose(Transform, Own, Billboard)}, eight: ${whose(Own, Own, Own, Own, Own, Own, Own, Other)}`)
  say(`the sdk's own, defined by name: ${whose(Name)} ${whose(Tags)}`)
  say(`with values from before the core: ${whose(Early)} ${whose(VisibilityComponent)}`)
  say(`defined after the core: ${whose(Late)} ${whose(Late, Own)}, and from the moment it was: ${lateAtOnce}`)
  say(`asked through the engine: ${through(Own)} ${through(Transform, Late)} ${through(Own, PointerEventsResult)} ${through({ ...Own, get: () => undefined })}`)
  say(`grow-only: ${whose(PointerEventsResult)}, with one: ${whose(Own, PointerEventsResult)} ${whose(PointerEventsResult, Own)}`)
  say(`a get of the scene's: ${whose({ ...Own, get: () => undefined })} ${whose(Other, { ...Own, get: () => undefined })}`)
  say(`a has of the scene's: ${whose(Own, { ...Other, has: () => true })}, where it is not asked: ${whose({ ...Other, has: () => true }, Own)}`)
  say(`an iterator of the scene's: ${whose({ ...Own, iterator: () => [] })}, where it is not asked: ${whose(Other, { ...Own, iterator: () => [] })}`)
  say(`a copy: ${whose({ ...Own })}, nine: ${whose(Own, Own, Own, Own, Own, Own, Own, Own, Other)}, none: ${whose()}, not a component: ${whose(Own, undefined)} ${whose({})} ${whose(5)}`)
  say(`and what it answers: ${Array.from(engine.getEntitiesWith(Late, Own), ([entity, late, own]) => `${entity}:${late.n}+${own.n}`).join(' ')}`)
}
