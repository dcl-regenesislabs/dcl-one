// The object a scene reads when an engine has sent a value as bytes: what a value's bytes are
// made into, for Transform, TweenState, Material and EngineInfo, read through every way a scene
// has of reaching a stored value. The engine's half is in `tests/decode.rs`: a table of byte strings
// for each component, every one of them sent to an entity of each group below. This half
// reads them and logs each as `describe.ts` writes a value, which is everything a scene could
// tell two objects apart by.
//
// With a native core that receives, the first message for an entity is the SDK's to deal with
// and the later ones are the core's own. So every entity here is given the component by the
// scene in its first tick, which also puts the component's entities in the order they are
// made in; is sent a first value at 2, which is the SDK's; and is sent the value under test
// at 3, which is the core's.
//
// A group of entities for each way of reaching a value, so that no read comes before the one
// the group is for. With `values` in `scene.json` as n, the nth group's entities are
// `512 + group * n` onwards, one for each of the table's values:
//
//  0 iterator      the component's own `iterator()`, left when the group has been gone through
//  1 query         `engine.getEntitiesWith(component)`, left likewise
//  2 query-first   `engine.getEntitiesWith(component, Own)`; these have an `Own`
//  3 get
//  4 getOrNull
//  5 getMutable
//  6 getMutableOrNull
//  7 has           asked `has` at 3 and nothing else until 6, when `getMutableOrNull` reads it
//  8 query-second  `engine.getEntitiesWith(Own, component)`; these have an `Own`
//  9 late          not read until 6
// 10 never         not read at all: the engine sends another value at 5, which is read at 6
// 11 replaced      `createOrReplace` at 3, before any read
// 12 deleted       `deleteFrom` at 3, before any read; what it returns is the value
//
// The iterator and the queries go through a component from its first entity, which is why
// their groups come first and the groups that are not to be read yet come after.
//
// A value read with `getMutable` is marked as changed and written out again at the end of the
// tick, so what each tick sends holds the two engines to writing what they read alike. With
// `readOnly` in `scene.json` nothing is marked: groups 5 and 6 are not read, and 7 is asked
// `has` and no more. That is for values the two engines read alike and are known not to
// write alike, for reasons that are not the decoder's (`tests/decode.rs` has them).
import { Billboard, EngineInfo, Entity, Material, Transform, TweenState, engine } from '@dcl/sdk/ecs'
import * as EngineApi from '~system/EngineApi'
import { asked, clock } from '../clock'
import { describer } from '../describe'
import { Any, Own, dumped, entities, inner, say } from '../stores'

const GROUPS = [
  'iterator',
  'query',
  'query-first',
  'get',
  'getOrNull',
  'getMutable',
  'getMutableOrNull',
  'has',
  'query-second',
  'late',
  'never',
  'replaced',
  'deleted'
] as const

type Group = (typeof GROUPS)[number]

/**
 * What a read answers with, and what the same read answers with again, with what they share.
 * A copy (`get`, `getOrNull`) is described whole the second time, be it the very object the
 * first was or another: which of those it is, is for `differs: reuse` to say. So is a `get`
 * after a loop or a query has handed the value over. What `getMutable` answers with is the
 * stored object both times, and is said to be.
 */
function twice(read: () => unknown, copy = false): string {
  const describe = describer()
  return `${describe(read())} | again ${describe(read(), copy)}`
}

function decodeScene(component: Any, counted: boolean) {
  const count = asked.values ?? 0
  const made = entities(GROUPS.length * count)
  const first = (group: Group) => GROUPS.indexOf(group) * count
  const of = (group: Group, index: number) => made[first(group) + index]
  /** The place in its group of an entity a loop came to, if it is in that group. */
  const place = (group: Group, entity: Entity) => {
    const index = made.indexOf(entity) - first(group)
    return index >= 0 && index < count ? index : undefined
  }
  const each = (group: Group, read: (entity: Entity, index: number) => void) => {
    for (let index = 0; index < count; index++) read(of(group, index), index)
  }

  engine.addSystem(() => {
    if (clock.t === 1) {
      for (const entity of made) component.create(entity)
      each('query-first', (entity, index) => Own.create(entity, { n: index }))
      each('query-second', (entity, index) => Own.create(entity, { n: index }))
    }

    if (clock.t === 3) {
      each('has', (entity, index) => say(`has ${index}: ${component.has(entity)}`))
      each('get', (entity, index) => say(`get ${index}: ${twice(() => component.get(entity), true)}`))
      each('getOrNull', (entity, index) => say(`getOrNull ${index}: ${twice(() => component.getOrNull(entity), true)}`))
      if (!asked.readOnly) {
        each('getMutable', (entity, index) => say(`getMutable ${index}: ${twice(() => component.getMutable(entity))}`))
        each('getMutableOrNull', (entity, index) =>
          say(`getMutableOrNull ${index}: ${twice(() => component.getMutableOrNull(entity))}`)
        )
      }
      each('replaced', (entity, index) => {
        const describe = describer()
        say(`replaced ${index}: ${describe(component.createOrReplace(entity))} | read ${describe(component.get(entity))}`)
      })
      each('deleted', (entity, index) => {
        say(`deleted ${index}: ${describer()(component.deleteFrom(entity))} | has ${component.has(entity)}`)
      })

      // (each loop is left as its group's last entity has been read, with no step past it)
      for (const [entity, value] of inner(component).iterator()) {
        const index = place('iterator', entity)
        const describe = describer()
        say(`iterator ${index}: ${describe(value)} | read ${describe(component.get(entity), true)}`)
        if (index === count - 1) break
      }
      for (const [entity, value] of engine.getEntitiesWith(component)) {
        const index = place('query', entity)
        if (index === undefined) continue
        const describe = describer()
        say(`query ${index}: ${describe(value)} | read ${describe(component.get(entity), true)}`)
        if (index === count - 1) break
      }
      for (const [entity, value, own] of engine.getEntitiesWith(component, Own)) {
        const index = place('query-first', entity)
        const describe = describer()
        say(`query-first ${index}: ${describe(value)} with ${describe(own)} | read ${describe(component.get(entity), true)}`)
        if (index === count - 1) break
      }
      for (const [entity, own, value] of engine.getEntitiesWith(Own, component)) {
        const index = place('query-second', entity)
        if (index === undefined) continue
        const describe = describer()
        say(`query-second ${index}: ${describe(value)} with ${describe(own)} | read ${describe(component.get(entity), true)}`)
      }
    }

    if (clock.t === 6) {
      each('late', (entity, index) => say(`late ${index}: ${twice(() => component.get(entity), true)}`))
      if (!asked.readOnly) {
        each('has', (entity, index) => say(`has, then ${index}: ${twice(() => component.getMutableOrNull(entity))}`))
      }
      each('never', (entity, index) => say(`never ${index}: ${twice(() => component.getOrNull(entity), true)}`))
    }

    // Not compared (V8 has no core to say): how many messages the core dealt with itself, how
    // many of their values it made itself, and how many it had the SDK's decoder make.
    if (counted && clock.t === 7) {
      const receiving = (EngineApi as { ecs?: { receiving?: { counts(): number[] } } }).ecs?.receiving
      const [dealt, , itself, sdk] = receiving ? receiving.counts() : []
      say(`the core dealt with ${dealt}, made ${itself} values itself and had the sdk make ${sdk}`)
    }
  })
}

export const decode: Record<string, () => void> = {
  'decode-transform': () => decodeScene(Transform, false),
  'decode-tween-state': () => decodeScene(TweenState, false),
  'decode-material': () => decodeScene(Material, false),
  'decode-engine-info': () => decodeScene(EngineInfo, false),
  // held to what they say in the guest, not compared
  'decode-transform-counted': () => decodeScene(Transform, true),
  'decode-tween-state-counted': () => decodeScene(TweenState, true),
  'decode-material-counted': () => decodeScene(Material, true),
  'decode-engine-info-counted': () => decodeScene(EngineInfo, true),
  // a component the core does not make the values of, which is every one but those four
  'decode-billboard-counted': () => decodeScene(Billboard, true),
  'decode-throws': decodeThrows,
  'decode-prototype': decodePrototype
}

// A scene that has put fields of its own on `Object.prototype`, under names the three
// components' values have. The fields of an object literal are its own whatever its
// prototype has, and so are those of every object the SDK's decoder makes: nothing of the
// prototype's is called as a value is made, and nothing of it shows through a key that is
// `undefined`. An entity for each component, a to c, 512 to 514, sent a value at 2, which is
// the SDK's to deal with, and at 3 and 4.
function decodePrototype() {
  const [a, b, c] = entities(3)
  let called = 0
  for (const name of ['rotation', 'currentTime', 'gltf', '$case', 'pbr', 'castShadows', 'gltfSrc']) {
    Object.defineProperty(Object.prototype, name, {
      configurable: true,
      get: () => "the prototype's",
      set: () => {
        called += 1
      }
    })
  }
  engine.addSystem(() => {
    const describe = describer()
    const read = (component: Any, entity: Entity) => describe(component.getOrNull(entity))
    say(`a ${read(Transform, a)} | b ${read(TweenState, b)} | c ${read(Material, c)}`)
    const material: any = Material.getOrNull(c)
    const pbr = material?.material?.pbr
    say(`c's gltf ${describe(material?.gltf)}, its castShadows ${describe(pbr?.castShadows)}; called ${called}`)
  })
}

// Bytes a decoder throws on. The tick they arrive in throws before any of the scene's systems
// run and sends nothing, and the scene's host runs the tick again; so each of these is sent by
// itself, in an answer that says nothing else. An entity for each component, a to c, 512 to
// 514, spoken of at 2 and 3 before anything is wrong, and d, 515, whose first message is one a
// decoder throws on, which is the SDK's to deal with in either engine. Each tick says what
// the four have, and every third what each component has been sent, with its timestamps.
//
// e to j, 516 to 521, are for `differs`: bystanders, spoken of in the answer that has the
// bytes a decoder throws on.
function decodeThrowsScene(differs: boolean) {
  const [a, b, c, d, ...bystanders] = entities(10)
  engine.addSystem(() => {
    const describe = describer()
    const read = (component: Any, entity: Entity) => describe(component.getOrNull(entity))
    say(`a ${read(Transform, a)} | b ${read(TweenState, b)} | c ${read(Material, c)} | d ${read(TweenState, d)}`)
    if (clock.t % 3 === 0) {
      say(`dumped: ${dumped(Transform)} | ${dumped(TweenState)} | ${dumped(Material)}`)
    }
    if (!differs) return
    // read to be written, and not changed: written out only if its bytes are not the ones
    // the component last sent or was sent
    if (clock.t === 6) TweenState.getMutable(b)
    say(`bystanders ${bystanders.map((entity) => TweenState.getOrNull(entity)?.state ?? '-').join(' ')}`)
  })
}

function decodeThrows() {
  decodeThrowsScene(false)
}

// Not compared: what differs between the two when a decoder throws, held to what it is
// (`tests/decode.rs`).
export const decodeDiffers = {
  'differs: decode throws': () => decodeThrowsScene(true)
}
