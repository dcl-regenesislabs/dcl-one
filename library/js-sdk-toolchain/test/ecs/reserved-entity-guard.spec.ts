import { Engine } from '../../packages/@dcl/ecs/src/engine'
import type {
  GrowOnlyValueSetComponentDefinition,
  LastWriteWinElementSetComponentDefinition
} from '../../packages/@dcl/ecs/src/engine/component'
import type { Entity } from '../../packages/@dcl/ecs/src/engine/entity'
import { EntityUtils } from '../../packages/@dcl/ecs/src/engine/entity'
import { NetworkEntity as defineNetworkEntity } from '../../packages/@dcl/ecs/src/components'
import { Schemas } from '../../packages/@dcl/ecs/src/schemas'
import type { ByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import { ReadWriteByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import {
  AppendValueOperation,
  DeleteComponent,
  DeleteComponentNetwork,
  DeleteEntity,
  DeleteEntityNetwork,
  PutComponentOperation,
  PutNetworkComponentOperation
} from '../../packages/@dcl/ecs/src/serialization/crdt'
import type { Transport } from '../../packages/@dcl/ecs/src/systems/crdt/types'
import { createRendererTransport } from '../../packages/@dcl/sdk/src/internal/transports/rendererTransport'

/**
 * The entities the renderer reserves (the root, the player, the camera, and the numbers it
 * hands to the avatars of other players) are the renderer's to change. `engine.removeEntity`
 * already leaves them alone; this is the other half: a message that ARRIVES for one is taken
 * only from a transport that says it may change those (`Transport.allowReservedEntities`),
 * which the transport to the renderer does. From any other transport, one for peers or one a
 * scene made, it is dropped: nothing is changed, no timestamp is kept, and it is not passed on.
 *
 * This is the engine of this SDK in every case, not only for a bundle of the SDK for scenes
 * with an authoritative server, which has the same guard and whose own tests of it are in
 * `crdt-authoritative.spec.ts`.
 */
describe('Messages that arrive for an entity the renderer reserves', () => {
  const AVATAR = EntityUtils.toEntityId(32, 0)
  // a timestamp that wins against what is here, so that it is the guard that turns it away
  const WINNING = 100

  const addressSchema = Schemas.Map({ address: Schemas.String })
  const emoteSchema = Schemas.Map({ timestamp: Schemas.Int, emote: Schemas.String })

  let engine: ReturnType<typeof Engine>
  let RendererOwned: LastWriteWinElementSetComponentDefinition<{ address: string }>
  let EmoteStream: GrowOnlyValueSetComponentDefinition<{ timestamp: number; emote: string }>

  function transport(more: Partial<Transport>, sent?: unknown[]): Transport {
    const made: Transport = {
      send: async (message) => {
        sent?.push(message)
      },
      filter: () => true,
      ...more
    }
    engine.addTransport(made)
    return made
  }

  // A transport, and one frame of messages handed to it. `trusted` is the renderer's
  // transport; one that is not stands in for a peer.
  function inject(trusted: boolean, write: (frame: ByteBuffer) => void): void {
    const made = transport(trusted ? { type: 'renderer', allowReservedEntities: true } : { type: 'network' })
    const frame = new ReadWriteByteBuffer()
    write(frame)
    made.onmessage!(frame.toBinary())
  }

  function address(address: string): Uint8Array {
    const buffer = new ReadWriteByteBuffer()
    addressSchema.serialize({ address }, buffer)
    return buffer.toBinary()
  }

  function emote(timestamp: number, emote: string): Uint8Array {
    const buffer = new ReadWriteByteBuffer()
    emoteSchema.serialize({ timestamp, emote }, buffer)
    return buffer.toBinary()
  }

  beforeEach(async () => {
    engine = Engine({ onChangeFunction: () => {} })
    RendererOwned = engine.defineComponentFromSchema('test::renderer-owned', addressSchema)
    EmoteStream = engine.defineValueSetComponentFromSchema('test::emote-stream', emoteSchema, {
      timestampFunction: (value) => value.timestamp,
      maxElements: 10
    })
    RendererOwned.create(AVATAR, { address: '0xabc' })
    await engine.update(1 / 30)
  })

  describe('from a transport that may not change them', () => {
    it('should not remove the entity', async () => {
      inject(false, (frame) => DeleteEntity.write(AVATAR, frame))
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(AVATAR)).toEqual({ address: '0xabc' })
      expect(Array.from(engine.getEntitiesWith(RendererOwned)).map(([entity]) => entity)).toContain(AVATAR)
    })

    it('should not take a put, though its timestamp would win', async () => {
      inject(false, (frame) =>
        PutComponentOperation.write(AVATAR, WINNING, RendererOwned.componentId, address('0xevil'), frame)
      )
      await engine.update(1 / 30)
      expect(RendererOwned.get(AVATAR)).toEqual({ address: '0xabc' })
    })

    it('should not take a component away', async () => {
      inject(false, (frame) => DeleteComponent.write(AVATAR, RendererOwned.componentId, WINNING, frame))
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(AVATAR)).toEqual({ address: '0xabc' })
    })

    it('should not take an appended value', async () => {
      inject(false, (frame) => AppendValueOperation.write(AVATAR, 0, EmoteStream.componentId, emote(1, 'wave'), frame))
      await engine.update(1 / 30)
      expect(EmoteStream.get(AVATAR).size).toBe(0)
    })

    it('should keep no timestamp of what it dropped: a later, older put of the renderer is taken', async () => {
      inject(false, (frame) =>
        PutComponentOperation.write(AVATAR, WINNING, RendererOwned.componentId, address('0xevil'), frame)
      )
      await engine.update(1 / 30)
      inject(true, (frame) =>
        PutComponentOperation.write(AVATAR, WINNING - 50, RendererOwned.componentId, address('0xreal'), frame)
      )
      await engine.update(1 / 30)
      expect(RendererOwned.get(AVATAR)).toEqual({ address: '0xreal' })
    })

    it('should not pass what it dropped on to the other transports', async () => {
      const toTheRenderer: unknown[] = []
      transport({ type: 'renderer', allowReservedEntities: true }, toTheRenderer)
      await engine.update(1 / 30)
      toTheRenderer.splice(0)
      // one of a component the engine has, and one of a component it has not, which is passed
      // on without being read
      inject(false, (frame) => {
        PutComponentOperation.write(AVATAR, WINNING, RendererOwned.componentId, address('0xevil'), frame)
        PutComponentOperation.write(AVATAR, WINNING, 2999, address('0xevil'), frame)
      })
      await engine.update(1 / 30)
      expect(toTheRenderer.map((message) => (message as Uint8Array).byteLength)).toEqual([0])
    })

    it('should not take a message for peers that names a reserved entity of this scene', async () => {
      // as a scene that called `syncEntity` on a reserved entity has it
      const NetworkEntity = defineNetworkEntity(engine)
      NetworkEntity.create(AVATAR, { entityId: 7 as Entity, networkId: 0 })
      await engine.update(1 / 30)
      inject(false, (frame) => {
        PutNetworkComponentOperation.write(7 as Entity, WINNING, RendererOwned.componentId, 0, address('0xevil'), frame)
        DeleteComponentNetwork.write(7 as Entity, RendererOwned.componentId, WINNING + 1, 0, frame)
        DeleteEntityNetwork.write(7 as Entity, 0, frame)
      })
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(AVATAR)).toEqual({ address: '0xabc' })
    })

    it('should not take one from a transport typed as the renderer one that does not say it may', async () => {
      const made = transport({ type: 'renderer' })
      const frame = new ReadWriteByteBuffer()
      PutComponentOperation.write(AVATAR, WINNING, RendererOwned.componentId, address('0xevil'), frame)
      made.onmessage!(frame.toBinary())
      await engine.update(1 / 30)
      expect(RendererOwned.get(AVATAR)).toEqual({ address: '0xabc' })
    })

    it('should take every such message for an entity the scene made', async () => {
      const mine = engine.addEntity()
      RendererOwned.create(mine, { address: '0xmine' })
      await engine.update(1 / 30)
      inject(false, (frame) =>
        PutComponentOperation.write(mine, WINNING, RendererOwned.componentId, address('0xpeer'), frame)
      )
      await engine.update(1 / 30)
      expect(RendererOwned.get(mine)).toEqual({ address: '0xpeer' })
      inject(false, (frame) => DeleteEntity.write(mine, frame))
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(mine)).toBeNull()
    })
  })

  describe('from the transport to the renderer', () => {
    it('should remove the components of the entity, as when a player leaves', async () => {
      inject(true, (frame) => DeleteEntity.write(AVATAR, frame))
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(AVATAR)).toBeNull()
    })

    it('should take a put', async () => {
      inject(true, (frame) =>
        PutComponentOperation.write(AVATAR, WINNING, RendererOwned.componentId, address('0xreal'), frame)
      )
      await engine.update(1 / 30)
      expect(RendererOwned.get(AVATAR)).toEqual({ address: '0xreal' })
    })

    it('should take a component away', async () => {
      inject(true, (frame) => DeleteComponent.write(AVATAR, RendererOwned.componentId, WINNING, frame))
      await engine.update(1 / 30)
      expect(RendererOwned.getOrNull(AVATAR)).toBeNull()
    })

    it('should take an appended value', async () => {
      inject(true, (frame) => AppendValueOperation.write(AVATAR, 0, EmoteStream.componentId, emote(1, 'wave'), frame))
      await engine.update(1 / 30)
      expect(Array.from(EmoteStream.get(AVATAR))).toEqual([{ timestamp: 1, emote: 'wave' }])
    })

    it('should be what the transport this SDK makes for the renderer is', () => {
      const made = createRendererTransport({ crdtSendToRenderer: async () => ({ data: [] }) })
      expect(made.type).toBe('renderer')
      expect(made.allowReservedEntities).toBe(true)
    })
  })
})
