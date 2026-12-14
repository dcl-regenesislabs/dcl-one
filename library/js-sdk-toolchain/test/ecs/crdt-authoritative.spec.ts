// What an engine does when it is made for a bundle of the SDK for scenes with an authoritative
// server (`BuiltWith.authoritativePuts`), and the methods that SDK gives every component, which
// this SDK's components have whatever the engine is made for.
//
// The three suites that follow the first are that SDK's own tests (js-sdk-toolchain's
// `auth-server` branch at ee06955: `reserved-entity-guard.spec.ts`, and what that branch adds
// to `crdt-rules-lww.spec.ts` and `crdt-rules-gset.spec.ts`), as they are but for the engine
// of the guard's being made for such a bundle, and the methods being called as ones a
// component may lack.
import type { Entity } from '../../packages/@dcl/ecs/src'
import { CrdtMessageType, Engine, Schemas } from '../../packages/@dcl/ecs/src'
import type {
  GrowOnlyValueSetComponentDefinition,
  LastWriteWinElementSetComponentDefinition
} from '../../packages/@dcl/ecs/src/engine/component'
import { EntityUtils } from '../../packages/@dcl/ecs/src/engine/entity'
import { createValueSetComponentDefinitionFromSchema } from '../../packages/@dcl/ecs/src/engine/grow-only-value-set-component-definition'
import type { ByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import { ReadWriteByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import {
  AppendValueOperation,
  AuthoritativePutComponentOperation,
  DeleteComponent,
  DeleteComponentNetwork,
  DeleteEntity,
  DeleteEntityNetwork,
  PutComponentOperation,
  PutNetworkComponentOperation
} from '../../packages/@dcl/ecs/src/serialization/crdt'
import type { Transport } from '../../packages/@dcl/ecs/src/systems/crdt/types'

describe('An engine for a bundle of the SDK for an authoritative server', () => {
  const schema = Schemas.Map({ n: Schemas.Int })
  const bytes = (n: number) => {
    const buffer = new ReadWriteByteBuffer()
    schema.serialize({ n }, buffer)
    return buffer.toBinary()
  }

  // an engine, a component with a value at its third timestamp for one entity, and a
  // transport beside none that keeps what it is sent
  async function start(builtWith?: { authoritativePuts: boolean }, type?: string) {
    const engine = Engine(undefined, builtWith)
    const sent: unknown[] = []
    const transport: Transport = {
      type,
      filter: () => true,
      send: async (message) => {
        sent.push(message)
      }
    }
    engine.addTransport(transport)
    const Component = engine.defineComponentFromSchema('test::authoritative', schema)
    const entity = engine.addEntity()
    for (const n of [1, 2, 3]) {
      Component.createOrReplace(entity, { n })
      await engine.update(1)
    }
    const receive = async (write: (buffer: ByteBuffer) => void) => {
      const buffer = new ReadWriteByteBuffer()
      write(buffer)
      transport.onmessage!(buffer.toBinary())
      await engine.update(1)
    }
    return { engine, Component, entity, sent, receive }
  }

  it('should take an authoritative put with an older timestamp, and keep its timestamp', async () => {
    const { Component, entity, receive } = await start({ authoritativePuts: true })
    await receive((buffer) =>
      AuthoritativePutComponentOperation.write(entity, 1, Component.componentId, bytes(40), buffer)
    )
    expect(Component.get(entity)).toStrictEqual({ n: 40 })
    expect(Component.getCrdtState!(entity)).toStrictEqual({ data: bytes(40), timestamp: 1 })
  })

  it('should pass over an authoritative put when it is made for a scene of this SDK', async () => {
    const { Component, entity, receive } = await start()
    await receive((buffer) =>
      AuthoritativePutComponentOperation.write(entity, 1, Component.componentId, bytes(40), buffer)
    )
    expect(Component.get(entity)).toStrictEqual({ n: 3 })
  })

  it('should leave what was last sent as it was after an authoritative put', async () => {
    const { Component, entity, receive } = await start({ authoritativePuts: true })
    await receive((buffer) =>
      AuthoritativePutComponentOperation.write(entity, 1, Component.componentId, bytes(40), buffer)
    )
    // set to what was sent before the put: nothing to send
    Component.getMutable(entity).n = 3
    expect(Array.from(Component.getCrdtUpdates())).toHaveLength(0)
    Component.getMutable(entity).n = 7
    expect(Array.from(Component.getCrdtUpdates())).toMatchObject([{ timestamp: 2, data: bytes(7) }])
  })

  it('should send a value again that arrived and was then set here', async () => {
    for (const [builtWith, messages] of [
      [{ authoritativePuts: true }, 1],
      [undefined, 0]
    ] as const) {
      const { Component, entity, receive } = await start(builtWith)
      await receive((buffer) => PutComponentOperation.write(entity, 20, Component.componentId, bytes(45), buffer))
      expect(Component.get(entity)).toStrictEqual({ n: 45 })
      Component.getMutable(entity).n = 45
      expect(Array.from(Component.getCrdtUpdates())).toHaveLength(messages)
    }
  })

  it('should pass over the messages that name an entity as peers do, and make no entity for one', async () => {
    const { engine, Component, entity, receive } = await start({ authoritativePuts: true })
    const before = Array.from(engine.getEntitiesWith(Component)).length
    await receive((buffer) => {
      PutNetworkComponentOperation.write(900 as Entity, 5, Component.componentId, 77, bytes(9), buffer)
      DeleteComponentNetwork.write(entity, Component.componentId, 60, 77, buffer)
      DeleteEntityNetwork.write(entity, 77, buffer)
      PutComponentOperation.write(entity, 9, Component.componentId, bytes(9), buffer)
    })
    expect(Component.get(entity)).toStrictEqual({ n: 9 })
    expect(Array.from(engine.getEntitiesWith(Component))).toHaveLength(before)
  })

  it('should define no component for peers', () => {
    const names = (engine: ReturnType<typeof Engine>) =>
      Array.from(engine.componentsIter(), (component) => component.componentName)
    // (Transform is the engine's own, whatever its crdt system)
    expect(names(Engine(undefined, { authoritativePuts: true }))).toStrictEqual(['core::Transform'])
    expect(names(Engine())).toStrictEqual([
      'core::Transform',
      'core-schema::Network-Entity',
      'core-schema::Network-Parent'
    ])
  })

  it('should send a transport for peers one array, however long', async () => {
    const long = Schemas.Map({ text: Schemas.String })
    for (const [builtWith, given] of [
      [{ authoritativePuts: true }, 'one array'],
      [undefined, 'a list']
    ] as const) {
      const { engine, sent } = await start(builtWith, 'network')
      const error = jest.spyOn(console, 'error').mockImplementation(() => {})
      const Long = engine.defineComponentFromSchema('test::long', long)
      Long.create(engine.addEntity(), { text: 'long '.repeat(2600) })
      sent.splice(0)
      await engine.update(1)
      expect(sent).toHaveLength(1)
      expect(Array.isArray(sent[0]) ? 'a list' : 'one array').toBe(given)
      if (builtWith) {
        expect((sent[0] as Uint8Array).byteLength).toBeGreaterThan(13000)
        expect(error).not.toHaveBeenCalled()
      } else {
        // this SDK leaves a message that long out, and says so
        expect(sent[0]).toStrictEqual([])
        expect(error).toHaveBeenCalledTimes(1)
      }
      error.mockRestore()
    }
  })

  it('should log what applying a message throws, and apply the next', async () => {
    const { engine, Component, entity, receive } = await start({ authoritativePuts: true })
    const other = engine.addEntity()
    const error = jest.spyOn(console, 'error').mockImplementation(() => {})
    await receive((buffer) => {
      PutComponentOperation.write(entity, 9, Component.componentId, new Uint8Array([1, 2]), buffer)
      AuthoritativePutComponentOperation.write(entity, 9, Component.componentId, new Uint8Array([1]), buffer)
      PutComponentOperation.write(other, 9, Component.componentId, bytes(9), buffer)
    })
    expect(error).toHaveBeenCalledTimes(2)
    expect(error.mock.calls[0][0]).toBe('[receiveMessages] ERROR processing message')
    error.mockRestore()
    expect(Component.get(entity)).toStrictEqual({ n: 3 })
    expect(Component.get(other)).toStrictEqual({ n: 9 })
    // the put's timestamp was kept though its value was not: it is set before the value is read
    expect(Component.getCrdtState!(entity)!.timestamp).toBe(9)
  })

  it('should throw what applying a message throws when it is made for a scene of this SDK', async () => {
    const { Component, entity, receive } = await start()
    await expect(
      receive((buffer) => PutComponentOperation.write(entity, 9, Component.componentId, new Uint8Array([1, 2]), buffer))
    ).rejects.toThrow()
  })
})

/**
 * Receive-side guard for reserved-range entities.
 *
 * The renderer owns entity NUMBERS [0, RESERVED_STATIC_ENTITIES): root/player/camera plus
 * the range the avatar-communication system hands to remote players. `engine.removeEntity`
 * is a no-op on that range, and `receiveMessages` guards it as well: without that guard a
 * crafted CRDT frame from a peer (or any scene-added transport) could erase a live avatar's components (DELETE_ENTITY), overwrite them with a forged high
 * timestamp (PUT_COMPONENT), force-overwrite them bypassing timestamps entirely
 * (AUTHORITATIVE_PUT_COMPONENT), delete them (DELETE_COMPONENT), or append forged values
 * (APPEND_VALUE).
 *
 * Any mutation of a reserved-range entity must be honored ONLY from the trusted
 * host/renderer transport (Transport.allowReservedEntities), and rejected from any other
 * transport.
 */
describe('Receive-side guard for reserved (avatar) entities', () => {
  const AVATAR_SLOT_NUMBER = 32
  // Version 0 packs to the bare number; getEntityState reports it Reserved (number < bound).
  const AVATAR_SLOT = EntityUtils.toEntityId(AVATAR_SLOT_NUMBER, 0)
  // Any timestamp that beats the local LWW state, proving the guard (not conflict
  // resolution) is what rejects untrusted writes.
  const WINNING_TIMESTAMP = 100

  const addressSchema = Schemas.Map({ address: Schemas.String })
  const emoteSchema = Schemas.Map({ timestamp: Schemas.Int, emote: Schemas.String })

  let engine: ReturnType<typeof Engine>
  // Stands in for the renderer-owned, one-shot PlayerIdentityData on a live avatar: the
  // renderer sends it once per peer, so a local overwrite or purge is never repaired.
  let RendererOwned: LastWriteWinElementSetComponentDefinition<{ address: string }>
  // Stands in for a renderer-owned grow-only set (e.g. AvatarEmoteCommand).
  let EmoteStream: GrowOnlyValueSetComponentDefinition<{ timestamp: number; emote: string }>

  // Add a transport and feed it one CRDT frame written by `write`. `trusted` mirrors the
  // renderer transport's allowReservedEntities flag; an untrusted transport stands in for a
  // comms peer or an exploit injector.
  function inject(trusted: boolean, write: (frame: ByteBuffer) => void): void {
    const transport = {
      type: trusted ? 'renderer' : 'network',
      allowReservedEntities: trusted,
      send: async () => {},
      filter: () => true
    } as never as Parameters<typeof engine.addTransport>[0]
    engine.addTransport(transport)
    const frame = new ReadWriteByteBuffer()
    write(frame)
    ;(transport as unknown as { onmessage: (b: Uint8Array) => void }).onmessage(frame.toBinary())
  }

  function serializeAddress(address: string): Uint8Array {
    const buf = new ReadWriteByteBuffer()
    addressSchema.serialize({ address }, buf)
    return buf.toBinary()
  }

  function serializeEmote(timestamp: number, emote: string): Uint8Array {
    const buf = new ReadWriteByteBuffer()
    emoteSchema.serialize({ timestamp, emote }, buf)
    return buf.toBinary()
  }

  beforeEach(async () => {
    engine = Engine({ onChangeFunction: () => {} }, { authoritativePuts: true })
    RendererOwned = engine.defineComponentFromSchema('test::renderer-owned', addressSchema)
    EmoteStream = engine.defineValueSetComponentFromSchema('test::emote-stream', emoteSchema, {
      timestampFunction: (value) => value.timestamp,
      maxElements: 10
    })
    RendererOwned.create(AVATAR_SLOT, { address: '0xabc' })
    // Settle the local create so every injection below runs against clean CRDT state.
    await engine.update(1 / 30)
  })

  describe('inbound DELETE_ENTITY on a reserved entity', () => {
    describe('when it arrives from an untrusted transport (a comms peer / injected frame)', () => {
      it('should ignore the delete and keep the avatar component', async () => {
        inject(false, (frame) => DeleteEntity.write(AVATAR_SLOT, frame))

        await engine.update(1 / 30)

        expect(RendererOwned.getOrNull(AVATAR_SLOT)).not.toBeNull()
      })

      it('should keep the avatar resolvable by a getEntitiesWith query', async () => {
        inject(false, (frame) => DeleteEntity.write(AVATAR_SLOT, frame))

        await engine.update(1 / 30)

        expect(Array.from(engine.getEntitiesWith(RendererOwned))).toHaveLength(1)
      })
    })

    describe('when it arrives from the trusted host/renderer transport', () => {
      it('should apply the delete and purge the component, so genuine disconnects still work', async () => {
        inject(true, (frame) => DeleteEntity.write(AVATAR_SLOT, frame))

        await engine.update(1 / 30)

        expect(RendererOwned.getOrNull(AVATAR_SLOT)).toBeNull()
      })
    })

    // The guard must not over-reach: a delete for an entity the scene genuinely owns
    // (outside the reserved range) still applies, whatever transport it came from.
    describe('when it targets a scene-owned entity from an untrusted transport', () => {
      it('should apply the delete normally', async () => {
        const sceneEntity = engine.addEntity()
        RendererOwned.create(sceneEntity, { address: '0xdef' })

        inject(false, (frame) => DeleteEntity.write(sceneEntity, frame))

        await engine.update(1 / 30)

        expect(RendererOwned.getOrNull(sceneEntity)).toBeNull()
      })
    })
  })

  describe('inbound component operations on a reserved entity', () => {
    describe('when they arrive from an untrusted transport (a comms peer / injected frame)', () => {
      it('should ignore a PUT_COMPONENT even when its timestamp would win the LWW conflict', async () => {
        inject(false, (frame) =>
          PutComponentOperation.write(
            AVATAR_SLOT,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xhijacked'),
            frame
          )
        )

        await engine.update(1 / 30)

        expect(RendererOwned.get(AVATAR_SLOT).address).toBe('0xabc')
      })

      it('should ignore an AUTHORITATIVE_PUT_COMPONENT, which would otherwise bypass timestamps entirely', async () => {
        inject(false, (frame) =>
          AuthoritativePutComponentOperation.write(
            AVATAR_SLOT,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xhijacked'),
            frame
          )
        )

        await engine.update(1 / 30)

        expect(RendererOwned.get(AVATAR_SLOT).address).toBe('0xabc')
      })

      it('should ignore a DELETE_COMPONENT and keep the avatar component', async () => {
        inject(false, (frame) =>
          DeleteComponent.write(AVATAR_SLOT, RendererOwned.componentId, WINNING_TIMESTAMP, frame)
        )

        await engine.update(1 / 30)

        expect(RendererOwned.getOrNull(AVATAR_SLOT)).not.toBeNull()
      })

      it('should ignore an APPEND_VALUE and keep the grow-only set empty', async () => {
        inject(false, (frame) =>
          AppendValueOperation.write(AVATAR_SLOT, 0, EmoteStream.componentId, serializeEmote(1, 'wave'), frame)
        )

        await engine.update(1 / 30)

        expect(EmoteStream.get(AVATAR_SLOT).size).toBe(0)
      })

      it('should not poison local LWW timestamps: a later renderer write with a lower timestamp still applies', async () => {
        inject(false, (frame) =>
          PutComponentOperation.write(
            AVATAR_SLOT,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xhijacked'),
            frame
          )
        )
        await engine.update(1 / 30)

        // The renderer keeps counting from the real state (local timestamp is 1); if the
        // forged timestamp had reached the CRDT layer this write would lose and be
        // rejected forever.
        inject(true, (frame) =>
          PutComponentOperation.write(AVATAR_SLOT, 2, RendererOwned.componentId, serializeAddress('0xfed'), frame)
        )
        await engine.update(1 / 30)

        expect(RendererOwned.get(AVATAR_SLOT).address).toBe('0xfed')
      })
    })

    describe('when they arrive from the trusted host/renderer transport', () => {
      it('should apply a PUT_COMPONENT, so avatar streaming still works', async () => {
        inject(true, (frame) =>
          PutComponentOperation.write(
            AVATAR_SLOT,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xfed'),
            frame
          )
        )

        await engine.update(1 / 30)

        expect(RendererOwned.get(AVATAR_SLOT).address).toBe('0xfed')
      })

      it('should apply an AUTHORITATIVE_PUT_COMPONENT', async () => {
        inject(true, (frame) =>
          AuthoritativePutComponentOperation.write(
            AVATAR_SLOT,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xfed'),
            frame
          )
        )

        await engine.update(1 / 30)

        expect(RendererOwned.get(AVATAR_SLOT).address).toBe('0xfed')
      })

      it('should apply a DELETE_COMPONENT, so genuine cleanup still works', async () => {
        inject(true, (frame) => DeleteComponent.write(AVATAR_SLOT, RendererOwned.componentId, WINNING_TIMESTAMP, frame))

        await engine.update(1 / 30)

        expect(RendererOwned.getOrNull(AVATAR_SLOT)).toBeNull()
      })

      it('should apply an APPEND_VALUE, so grow-only streams (e.g. emotes) still work', async () => {
        inject(true, (frame) =>
          AppendValueOperation.write(AVATAR_SLOT, 0, EmoteStream.componentId, serializeEmote(1, 'wave'), frame)
        )

        await engine.update(1 / 30)

        expect(EmoteStream.get(AVATAR_SLOT).size).toBe(1)
      })
    })

    // The guard must not over-reach: component ops on an entity the scene genuinely owns
    // (outside the reserved range) still apply, whatever transport they came from.
    describe('when they target a scene-owned entity from an untrusted transport', () => {
      it('should apply a PUT_COMPONENT normally', async () => {
        const sceneEntity = engine.addEntity()
        RendererOwned.create(sceneEntity, { address: '0xdef' })
        await engine.update(1 / 30)

        inject(false, (frame) =>
          PutComponentOperation.write(
            sceneEntity,
            WINNING_TIMESTAMP,
            RendererOwned.componentId,
            serializeAddress('0xfed'),
            frame
          )
        )
        await engine.update(1 / 30)

        expect(RendererOwned.get(sceneEntity).address).toBe('0xfed')
      })
    })
  })
})

describe('LWW Component validation methods (as the SDK for an authoritative server has them)', () => {
  function createTestComponent() {
    const engine = Engine()
    return engine.defineComponentFromSchema('test-lww', Schemas.Int)
  }

  it('should handle __dry_run_updateFromCrdt method', () => {
    const component = createTestComponent()
    const buf = new ReadWriteByteBuffer()
    buf.writeInt8(42)

    const result = component.__dry_run_updateFromCrdt!({
      componentId: 1,
      data: buf.toBinary(),
      entityId: 123 as Entity,
      timestamp: 0,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // Should return StateUpdatedTimestamp for new entities
    expect(result).toBe(1) // ProcessMessageResultType.StateUpdatedTimestamp = 1
  })

  it('should handle validateBeforeChange with global callback', () => {
    const component = createTestComponent()
    let globalCallbackCalled = false
    let callbackValue: any = null

    // Test global validation callback (single argument overload)
    component.validateBeforeChange!((value) => {
      globalCallbackCalled = true
      callbackValue = value
      return true
    })

    // Trigger validation by calling __run_validateBeforeChange
    const entity = 123 as Entity
    const newValue = 42
    const result = component.__run_validateBeforeChange!(entity, newValue, 'test-sender', 'test-creator')

    expect(result).toBe(true)
    expect(globalCallbackCalled).toBe(true)
    expect(callbackValue).toMatchObject({
      entity,
      currentValue: undefined,
      newValue,
      senderAddress: 'test-sender',
      createdBy: 'test-creator'
    })
  })

  it('should handle validateBeforeChange with entity-specific callback', () => {
    const component = createTestComponent()
    let entityCallbackCalled = false
    let callbackValue: any = null
    const entity = 456 as Entity

    // Test entity-specific validation callback (two argument overload)
    component.validateBeforeChange!(entity, (value) => {
      entityCallbackCalled = true
      callbackValue = value
      return true
    })

    // Trigger validation by calling __run_validateBeforeChange
    const newValue = 99
    const result = component.__run_validateBeforeChange!(entity, newValue, 'entity-sender', 'entity-creator')

    expect(result).toBe(true)
    expect(entityCallbackCalled).toBe(true)
    expect(callbackValue).toMatchObject({
      entity,
      currentValue: undefined,
      newValue,
      senderAddress: 'entity-sender',
      createdBy: 'entity-creator'
    })
  })

  it('should handle validateBeforeChange with both global and entity callbacks', () => {
    const component = createTestComponent()
    let globalCalled = false
    let entityCalled = false
    const entity = 789 as Entity

    // Add both global and entity-specific validation
    component.validateBeforeChange!(() => {
      globalCalled = true
      return true
    })

    component.validateBeforeChange!(entity, () => {
      entityCalled = true
      return true
    })

    // Trigger validation
    const result = component.__run_validateBeforeChange!(entity, 55, 'dual-sender', 'dual-creator')

    expect(result).toBe(true)
    expect(globalCalled).toBe(true)
    expect(entityCalled).toBe(true)
  })

  it('should handle validation rejection when global callback returns false', () => {
    const component = createTestComponent()
    let globalCalled = false
    const entity = 111 as Entity

    // Global callback that rejects
    component.validateBeforeChange!(() => {
      globalCalled = true
      return false
    })

    const result = component.__run_validateBeforeChange!(entity, 33, 'reject-sender', 'reject-creator')

    expect(result).toBe(false)
    expect(globalCalled).toBe(true)
  })

  it('should handle validation rejection when entity callback returns false', () => {
    const component = createTestComponent()
    let entityCalled = false
    const entity = 222 as Entity

    // Entity callback that rejects
    component.validateBeforeChange!(entity, () => {
      entityCalled = true
      return false
    })

    const result = component.__run_validateBeforeChange!(entity, 44, 'entity-reject-sender', 'entity-reject-creator')

    expect(result).toBe(false)
    expect(entityCalled).toBe(true)
  })

  it('should get current value when validating existing entity', () => {
    const component = createTestComponent()
    const entity = 333 as Entity
    let callbackValue: any = null

    // Add some data to the entity first
    component.create(entity, 77)

    // Add validation callback
    component.validateBeforeChange!((value) => {
      callbackValue = value
      return true
    })

    // Trigger validation
    component.__run_validateBeforeChange!(entity, 88, 'current-sender', 'current-creator')

    expect(callbackValue.currentValue).toBe(77)
    expect(callbackValue.newValue).toBe(88)
  })

  it('should handle __dry_run_updateFromCrdt with existing entity', () => {
    const component = createTestComponent()
    const entity = 555 as Entity

    // Create entity with initial value
    component.create(entity, 100)

    const buf = new ReadWriteByteBuffer()
    buf.writeInt8(101)

    const result = component.__dry_run_updateFromCrdt!({
      componentId: 1,
      data: buf.toBinary(),
      entityId: entity,
      timestamp: 1,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // Should return StateUpdatedTimestamp for timestamp update
    expect(result).toBe(1) // ProcessMessageResultType.StateUpdatedTimestamp = 1
  })

  it('should handle validation with null entity (covers undefined branch)', () => {
    const component = createTestComponent()
    let globalCallbackCalled = false
    let callbackValue: any = null

    // Add global validation callback
    component.validateBeforeChange!((value) => {
      globalCallbackCalled = true
      callbackValue = value
      return true
    })

    // Test with null entity to cover the undefined branch in line 350
    // This will make entity && validateCallbacks.get(entity) return null
    const result = component.__run_validateBeforeChange!(10 as Entity, 42, 'null-sender', 'null-creator')

    expect(result).toBe(true)
    expect(globalCallbackCalled).toBe(true)
    expect(callbackValue.currentValue).toBe(undefined) // Should be undefined for null entity
    expect(callbackValue.entity).toBe(10)
    expect(callbackValue.newValue).toBe(42)
  })
})

describe('Grow-only component validation methods (as the SDK for an authoritative server has them)', () => {
  function createTestComponent() {
    return createValueSetComponentDefinitionFromSchema('test', 1, Schemas.Int, {
      maxElements: 10,
      timestampFunction(value) {
        return value
      }
    })
  }

  it('should handle __dry_run_updateFromCrdt method', () => {
    const component = createTestComponent()
    const buf = new ReadWriteByteBuffer()
    const result = component.__dry_run_updateFromCrdt!({
      componentId: 1,
      data: buf.toBinary(),
      entityId: 123 as Entity,
      timestamp: 0,
      type: CrdtMessageType.APPEND_VALUE
    })

    // Should return StateUpdatedData as per the implementation
    expect(result).toBe(5) // ProcessMessageResultType.StateUpdatedData = 5
  })

  it('should handle validateBeforeChange with global callback', () => {
    const component = createTestComponent()
    let globalCallbackCalled = false
    let callbackValue: any = null

    // Test global validation callback (single argument overload)
    component.validateBeforeChange!((value) => {
      globalCallbackCalled = true
      callbackValue = value
      return true
    })

    // Trigger validation by calling __run_validateBeforeChange
    const entity = 123 as Entity
    const newValue = [42]
    const result = component.__run_validateBeforeChange!(entity, newValue as any, 'test-sender', 'test-creator')

    expect(result).toBe(true)
    expect(globalCallbackCalled).toBe(true)
    expect(callbackValue).toMatchObject({
      entity,
      currentValue: [],
      newValue,
      senderAddress: 'test-sender',
      createdBy: 'test-creator'
    })
  })

  it('should handle validateBeforeChange with entity-specific callback', () => {
    const component = createTestComponent()
    let entityCallbackCalled = false
    let callbackValue: any = null
    const entity = 456 as Entity

    // Test entity-specific validation callback (two argument overload)
    component.validateBeforeChange!(entity, (value) => {
      entityCallbackCalled = true
      callbackValue = value
      return true
    })

    // Trigger validation by calling __run_validateBeforeChange
    const newValue = 99
    const result = component.__run_validateBeforeChange!(entity, newValue, 'entity-sender', 'entity-creator')

    expect(result).toBe(true)
    expect(entityCallbackCalled).toBe(true)
    expect(callbackValue).toMatchObject({
      entity,
      currentValue: [],
      newValue,
      senderAddress: 'entity-sender',
      createdBy: 'entity-creator'
    })
  })

  it('should handle validateBeforeChange with both global and entity callbacks', () => {
    const component = createTestComponent()
    let globalCalled = false
    let entityCalled = false
    const entity = 789 as Entity

    // Add both global and entity-specific validation
    component.validateBeforeChange!(() => {
      globalCalled = true
      return true
    })

    component.validateBeforeChange!(entity, () => {
      entityCalled = true
      return true
    })

    // Trigger validation
    const result = component.__run_validateBeforeChange!(entity, 55, 'dual-sender', 'dual-creator')

    expect(result).toBe(true)
    expect(globalCalled).toBe(true)
    expect(entityCalled).toBe(true)
  })

  it('should handle validation rejection when global callback returns false', () => {
    const component = createTestComponent()
    let globalCalled = false
    const entity = 111 as Entity

    // Global callback that rejects
    component.validateBeforeChange!(() => {
      globalCalled = true
      return false
    })

    const result = component.__run_validateBeforeChange!(entity, 33, 'reject-sender', 'reject-creator')

    expect(result).toBe(false)
    expect(globalCalled).toBe(true)
  })

  it('should handle validation rejection when entity callback returns false', () => {
    const component = createTestComponent()
    let entityCalled = false
    const entity = 222 as Entity

    // Entity callback that rejects
    component.validateBeforeChange!(entity, () => {
      entityCalled = true
      return false
    })

    const result = component.__run_validateBeforeChange!(entity, 44, 'entity-reject-sender', 'entity-reject-creator')

    expect(result).toBe(false)
    expect(entityCalled).toBe(true)
  })

  it('should get current value when validating existing entity', () => {
    const component = createTestComponent()
    const entity = 333 as Entity
    let callbackValue: any = null

    // Add some data to the entity first
    component.addValue(entity, 77)

    // Add validation callback
    component.validateBeforeChange!((value) => {
      callbackValue = value
      return true
    })

    // Trigger validation
    component.__run_validateBeforeChange!(entity, 88, 'current-sender', 'current-creator')

    expect(callbackValue.currentValue).toEqual([77])
    expect(callbackValue.newValue).toBe(88)
  })

  it('should handle validation with null entity (covers undefined branch)', () => {
    const component = createTestComponent()
    let globalCallbackCalled = false
    let callbackValue: any = null

    // Add global validation callback
    component.validateBeforeChange!((value) => {
      globalCallbackCalled = true
      callbackValue = value
      return true
    })

    // Test with null entity to cover the undefined branch in line 210
    // This will make entity && validateCallbacks.get(entity) return null
    const result = component.__run_validateBeforeChange!(10 as Entity, 42, 'null-sender', 'null-creator')

    expect(result).toBe(true)
    expect(globalCallbackCalled).toBe(true)
    expect(callbackValue.entity).toBe(10)
    expect(callbackValue.newValue).toBe(42)
  })
})
