// What is sent when the engine is not the only one to tell: a network transport beside the
// engine's, and entities shared with peers. Every other case has the engine's transport
// alone, which with a native core is the core sending by itself. With a second transport the
// SDK asks every component for its changes, writes those of the shared entities for both
// transports, and the core writes the rest for the engine: this holds that to the SDK alone.
//
// The second transport is made here, of the kind the SDK's own for peers is and with its
// filter, and logs what it is sent, so that what peers would be told is compared as what the
// engine is told is. (The SDK's own needs a profile, which arrives when it arrives.)
//
// a to d are 512 to 515:
// a  shared from the start: its Transform and the scene's own component are for peers, its
//    TextShape is not
// b  never shared
// c  shared from 5, with its Transform changed in that tick
// d  made at 6, shared, with a component of the scene's that nothing has had before
//    (`Other`: no component can be defined once a scene has started)
//
// The engine says something too, at 6: a Transform for b, which is the core's to deal with
// where the only other transport is for peers, and one for a, which is the SDK's.
import { Entity, NetworkEntity, SyncComponents, TextShape, Transform, engine } from '@dcl/sdk/ecs'
import { syncFilter } from '@dcl/sdk/network/filter'
import { clock } from '../clock'
import { Other, Own, say } from '../stores'

function hex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

function share(entity: Entity, id: number, components: number[]) {
  NetworkEntity.create(entity, { entityId: id as Entity, networkId: 0 })
  SyncComponents.create(entity, { componentIds: components })
}

export function sendShared() {
  engine.addTransport({
    type: 'network',
    filter: syncFilter(engine),
    send: async (messages) => {
      for (const message of [messages].flat()) {
        if (message.byteLength) say(`to peers: ${hex(message)}`)
      }
    }
  })
  const [a, b, c] = [engine.addEntity(), engine.addEntity(), engine.addEntity()]
  let d: Entity | undefined
  const at = (entity: Entity) => {
    const transform = Transform.getOrNull(entity)
    return transform ? `${transform.position.x},${transform.position.y}` : '-'
  }

  engine.addSystem(() => {
    const t = clock.t
    if (t === 1) {
      for (const entity of [a, b, c]) {
        Transform.create(entity, { position: { x: 1, y: 0, z: 0 } })
        Own.create(entity, { n: 1 })
      }
      for (const entity of [a, b]) TextShape.create(entity, { text: 'one' })
      share(a, 1, [Transform.componentId, Own.componentId])
    }
    // the same change to a shared entity and to one that is not, in the same tick: of a
    // component the core writes, of the scene's own, and of one that is not for peers
    if (t === 2) for (const entity of [a, b]) Transform.getMutable(entity).position.x = 2
    if (t === 3) for (const entity of [a, b]) Own.getMutable(entity).n = 3
    if (t === 4) for (const entity of [a, b]) TextShape.getMutable(entity).text = 'four'
    if (t === 5) {
      share(c, 2, [Transform.componentId])
      Transform.getMutable(c).position.x = 5
    }
    if (t === 6) {
      d = engine.addEntity()
      Transform.create(d, { position: { x: 6, y: 6, z: 0 } })
      share(d, 3, [Transform.componentId, Other.componentId])
      for (const entity of [b, d]) Other.create(entity, { m: 6 })
    }
    // marked as changed and left as it was, and a value taken away
    if (t === 7) {
      for (const entity of [a, b]) Transform.getMutable(entity)
      Own.deleteFrom(a)
      Own.deleteFrom(b)
    }
    if (t === 8) for (const entity of [a, b, c]) Transform.getMutable(entity).position.y = 8
    if (t === 9) engine.removeEntity(a)
    if (t === 10) for (const entity of [b, c]) Transform.getMutable(entity).position.x = 10
    say(`a ${at(a)} | b ${at(b)} | c ${at(c)} | d ${d === undefined ? '-' : at(d)}`)
  })
}
