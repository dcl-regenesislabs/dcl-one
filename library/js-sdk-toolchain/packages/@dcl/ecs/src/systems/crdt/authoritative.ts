// The crdt system of an engine that is given to a bundle of the SDK for scenes with an
// authoritative server, in place of the bundle's own (`BuiltWith.authoritativePuts`). It does
// what that SDK's `crdtSceneSystem` does, which is not what the one in `index.ts` does:
//
// - an authoritative put (message type 8) is read, and sets a component's value and timestamp
//   whatever is here (`__forceUpdateFromCrdt`);
// - messages of types 5 to 7 are passed over as unknown. Nothing here knows of an entity as
//   peers name it: none of the components the other system defines for that is defined
//   (`NetworkEntity`, `NetworkParent`), no entity is made for a message, no parent is fixed,
//   and a transport of any kind is sent one `Uint8Array`, however long. That SDK does all of
//   that outside its engine, in the bundle;
// - what applying a message throws is logged, and the next message is gone on to.
//
// And one thing that SDK has which the system in `index.ts` now has as well: a message for an
// entity the renderer reserves is dropped unless its transport says it may change those
// (`allowReservedEntities`).
//
// With a host's native core the same things are done through it, in the ways `index.ts` does
// them for this SDK: the core sends alone when its transport is the only one, writes the
// entities no peer knows of when the only other transport is one for peers, and deals with
// what the engine sends back as far as it can.
//
// One thing is not as that SDK has it, with a core that sends alone: a transport added while
// the engine's reply is waited for is sent nothing of that tick, where that SDK, which goes
// through its transports as they are by then, sends it the tick's messages. The core wrote
// them, and they are not here to hand on.
import type { Entity } from '../../engine/entity'
import { EntityState, MAX_U16 } from '../../engine/entity'
import type { ComponentDefinition } from '../../engine'
import type { PreEngine } from '../../engine/types'
import { componentNumberFromName } from '../../components/component-number'
import { ReadWriteByteBuffer } from '../../serialization/ByteBuffer'
import { AppendValueOperation, CrdtMessageProtocol } from '../../serialization/crdt'
import { DeleteComponent } from '../../serialization/crdt/deleteComponent'
import { DeleteEntity } from '../../serialization/crdt/deleteEntity'
import { PutComponentOperation } from '../../serialization/crdt/putComponent'
import { AuthoritativePutComponentOperation } from '../../serialization/crdt/authoritativePutComponent'
import type { CrdtMessageHeader, CrdtMessage } from '../../serialization/crdt/types'
import { CrdtMessageType } from '../../serialization/crdt/types'
import type { OnChangeFunction } from './index'
import { listedComponents } from './listed'
import type { BuiltWith, NativeCore, NativeReceiving, ReceiveMessage, Transport } from './types'

/**
 * @internal
 */
export function authoritativeCrdtSceneSystem(
  engine: PreEngine,
  onProcessEntityComponentChange: OnChangeFunction | null,
  acceptNativeCore: boolean,
  builtWith: BuiltWith
) {
  const transports: Transport[] = []
  // the native core of the transport that brought one, when this engine takes it
  let core: NativeCore | undefined
  let coreTransport: Transport | undefined
  // the core, when it also keeps what the engine sends back and deals with what it can of it
  let receiving: NativeReceiving | undefined
  let coreTransportId = 0

  // The two components that make an entity one other peers know of. The bundle defines them
  // when it has a use for them, so they are looked for by number and never defined here.
  const networkEntity = componentNumberFromName('core-schema::Network-Entity')
  const syncComponents = componentNumberFromName('core-schema::Sync-Components')

  // Messages that we received at transport.onMessage waiting to be processed
  const receivedMessages: ReceiveMessage[] = []
  // Messages already processed by the engine but that we need to broadcast to other transports.
  const broadcastMessages: ReceiveMessage[] = []

  /**
   * Reads a chunk of binary messages and adds all the valid
   * Component Operation Messages to `messages`
   * @param chunkMessage A chunk of binary messages
   * @param transportId tranport id to identiy messages
   */
  function readChunkMessage(chunkMessage: Uint8Array, transportId: number, messages: ReceiveMessage[]) {
    const buffer = new ReadWriteByteBuffer(chunkMessage)

    let header: CrdtMessageHeader | null
    while ((header = CrdtMessageProtocol.getHeader(buffer))) {
      const offset = buffer.currentReadOffset()
      let message: CrdtMessage | undefined = undefined
      if (header.type === CrdtMessageType.DELETE_COMPONENT) {
        message = DeleteComponent.read(buffer)!
      } else if (header.type === CrdtMessageType.PUT_COMPONENT) {
        message = PutComponentOperation.read(buffer)!
      } else if (header.type === CrdtMessageType.AUTHORITATIVE_PUT_COMPONENT) {
        message = AuthoritativePutComponentOperation.read(buffer)!
      } else if (header.type === CrdtMessageType.DELETE_ENTITY) {
        message = DeleteEntity.read(buffer)!
      } else if (header.type === CrdtMessageType.APPEND_VALUE) {
        message = AppendValueOperation.read(buffer)!
      } else {
        // Unknown message, we skip it (including NETWORK messages)
        buffer.incrementReadOffset(header.length)
      }
      if (message) {
        messages.push({
          ...message,
          transportId,
          messageBuffer: buffer.buffer().subarray(offset, buffer.currentReadOffset())
        })
      }
    }
  }

  /**
   *
   * @param transportId tranport id to identiy messages
   * @returns a function to process received messages
   */
  function parseChunkMessage(transportId: number) {
    /**
     * Receives a chunk of binary messages and stores all the valid
     * Component Operation Messages at messages queue
     * @param chunkMessage A chunk of binary messages
     */
    return function parseChunkMessage(chunkMessage: Uint8Array) {
      const waiting = receivedMessages.length
      readChunkMessage(chunkMessage, transportId, receivedMessages)
      // a core that receives has a queue of its own, and is told where these come in it
      if (receiving && receivedMessages.length > waiting) receiving.mark(receivedMessages.length - waiting)
    }
  }

  /**
   * Return and clear the messaes queue
   * @returns messages recieved by the transport to process on the next tick
   */
  function getMessages<T = unknown>(value: T[]) {
    const messagesToProcess = value.splice(0, value.length)
    return messagesToProcess
  }

  /**
   * Reserved-range entities (root/player/camera + avatars, entity number <
   * RESERVED_STATIC_ENTITIES) are host-owned: only a transport flagged with
   * `allowReservedEntities` (the host/renderer) may mutate or delete them.
   */
  function isTrustedForReservedEntities(transportId: number | undefined): boolean {
    return transportId !== undefined && !!transports[transportId]?.allowReservedEntities
  }

  /**
   * This fn will be called on every tick.
   * Process all the messages queue received by the transport
   */
  async function receiveMessages() {
    const entitiesShouldBeCleaned: Entity[] = []

    if (receiving) {
      // The engine's replies are with the core, which deals with what it can of them and
      // answers with what is left to here, in the order everything arrived: bytes of the
      // engine's to read as ever, or how many of the messages read here come next. (A message
      // the core fails on is among those bytes, to fail here and be logged: `builtWith`.)
      const alone = transports.every((transport) => transport === coreTransport || transport.type === 'network')
      const handedBack: ReceiveMessage[] = []
      for (let next = receiving.next(alone); next !== undefined; next = receiving.next(alone)) {
        if (typeof next === 'number') {
          for (const msg of receivedMessages.splice(0, next)) receiveMessage(msg, entitiesShouldBeCleaned)
        } else {
          readChunkMessage(next, coreTransportId, handedBack)
          for (const msg of handedBack.splice(0, handedBack.length)) receiveMessage(msg, entitiesShouldBeCleaned)
        }
      }
    }
    for (const msg of getMessages(receivedMessages)) receiveMessage(msg, entitiesShouldBeCleaned)

    // the last stage of the syncrhonization is to delete the entities
    for (const entity of entitiesShouldBeCleaned) {
      for (const definition of engine.componentsIter()) {
        // TODO: check this with pato/pravus
        definition.entityDeleted(entity, true)
      }
      engine.entityContainer.updateRemovedEntity(entity)
      receiving?.removed(entity)
      // which removes every earlier version of the entity too, and those were not told
      if (entity > MAX_U16) core?.input?.deleted()
      onProcessEntityComponentChange && onProcessEntityComponentChange(entity, CrdtMessageType.DELETE_ENTITY)
    }
  }

  /**
   * Process one message received by a transport. An entity it removes is added to
   * `entitiesShouldBeCleaned`, to be cleaned when every message has been processed.
   */
  function receiveMessage(msg: ReceiveMessage, entitiesShouldBeCleaned: Entity[]) {
    // Simple CRDT processing - no network logic

    if (msg.type === CrdtMessageType.DELETE_ENTITY) {
      // Reject an inbound DELETE_ENTITY on a reserved entity from an untrusted
      // transport (a comms peer, or a scene-added transport). The allocator half
      // is already guarded (engine.removeEntity is a no-op on this range); this
      // closes the receive-side half.
      const isReserved = engine.entityContainer.getEntityState(msg.entityId) === EntityState.Reserved
      if (isReserved && !isTrustedForReservedEntities(msg.transportId)) {
        return
      }
      entitiesShouldBeCleaned.push(msg.entityId)
      broadcastMessages.push(msg)
      return
    }
    const entityState = engine.entityContainer.getEntityState(msg.entityId)

    // Skip updates from removed entities
    if (entityState === EntityState.Removed) return

    // Reject component operations (PUT/DELETE/APPEND, including AUTHORITATIVE_PUT
    // which bypasses timestamps entirely) on reserved entities from untrusted
    // transports. Dropping before updateFromCrdt keeps local LWW timestamps
    // unpoisoned by forged high timestamps, and also prevents the
    // unknown-component rebroadcast below from relaying forged reserved-entity
    // data to other transports (including the renderer).
    if (entityState === EntityState.Reserved && !isTrustedForReservedEntities(msg.transportId)) return

    // Entities with unknown state should update its entity state
    if (entityState === EntityState.Unknown) {
      engine.entityContainer.updateUsedEntity(msg.entityId)
      // which removes every earlier version of the entity, with nothing said to its components
      if (msg.entityId > MAX_U16) core?.input?.deleted()
    }
    // A core that receives deals with the engine's later messages for this entity itself:
    // those of a reserved entity only if the engine's transport is one that may change them.
    if (entityState !== EntityState.Reserved || isTrustedForReservedEntities(coreTransportId)) {
      receiving?.used(msg.entityId)
    }

    // Only process component-related messages (not DELETE_ENTITY)
    if ('componentId' in msg) {
      const component = engine.getComponentOrNull(msg.componentId)

      if (component) {
        // Handle authoritative messages differently - they force the state regardless of timestamp
        const tryUpdate = () => {
          try {
            return msg.type === CrdtMessageType.AUTHORITATIVE_PUT_COMPONENT
              ? component.__forceUpdateFromCrdt!(msg)
              : component.updateFromCrdt(msg)
          } catch (e) {
            console.error('[receiveMessages] ERROR processing message', msg, e)
            return null
          }
        }

        const result = tryUpdate()
        if (!result) return

        const [conflictMessage, value] = result

        if (!conflictMessage) {
          // Add message to broadcast queue when no conflict
          broadcastMessages.push(msg)
          onProcessEntityComponentChange && onProcessEntityComponentChange(msg.entityId, msg.type, component, value)
        }
      } else {
        // Component not found - still broadcast for editor compatibility
        /* istanbul ignore next */
        broadcastMessages.push(msg)
      }
    }
  }

  /**
   * With the bundle's transport for peers beside the core's, the entities other peers know
   * about are the only ones both transports are told of. Those are written out here, and the
   * core sends the rest. Any other kind of transport may want every message, so then there is
   * no such split.
   */
  function entitiesSharedWithPeers(): Set<Entity> | undefined {
    if (!core || transports.some((transport) => transport !== coreTransport && transport.type !== 'network')) {
      return undefined
    }
    const shared = new Set<Entity>()
    for (const number of [networkEntity, syncComponents]) {
      const component = engine.getComponentOrNull(number)
      if (component) for (const [entity] of component.iterator()) shared.add(entity)
    }
    return shared
  }

  // what is kept of the engine's components from tick to tick
  const { components, changed, remaining, offered, coreWrites, tellPending, quiet } = listedComponents(engine)

  // What the core wrote comes back only for a component with onChange callbacks waiting.
  function reportWrittenByCore(written: number[]) {
    if (!onProcessEntityComponentChange) return
    for (let at = 0; at < written.length; at += 3) {
      const component = engine.getComponentOrNull(written[at])
      const entity = written[at + 1] as Entity
      if (!component) continue
      if (written[at + 2]) {
        onProcessEntityComponentChange(entity, CrdtMessageType.PUT_COMPONENT, component, component.get(entity))
      } else {
        onProcessEntityComponentChange(entity, CrdtMessageType.DELETE_COMPONENT, component, undefined)
      }
    }
  }

  // The core's changes written now, with the `onChange` callbacks of what it wrote called as
  // they are without a core: once a component's changes are written and before a later
  // component's are. What a callback changes of a later component then goes with this tick,
  // and of an earlier one, or of its own, with the next.
  function holdCoreChanges(core: NativeCore) {
    let written = core.hold!()
    reportWrittenByCore(written)
    while (written.length > 0) {
      written = core.hold!(true)
      reportWrittenByCore(written)
    }
  }

  /**
   * With a native core and nothing but its transport to feed, the core writes and sends the
   * components it has taken, and only the rest are written here.
   */
  async function sendMessagesThroughCore(core: NativeCore, entitiesDeletedThisTick: Entity[]) {
    // with one transport, what it sent has nowhere to be passed on to
    getMessages(broadcastMessages)
    const transport = coreTransport!
    const buffer = new ReadWriteByteBuffer()

    // the components the core writes first, as they come first in a bundle (`sendMessages`)
    if (core.hold) holdCoreChanges(core)

    let list = components()
    let reached: Set<ComponentDefinition<unknown>> | undefined
    for (let at = 0; at < list.length; at++) {
      const entry = list[at]
      if (entry.written ?? offered(entry, core)) continue
      const component = entry.component
      const updates = component.getCrdtUpdates()
      for (const message of updates) {
        if (transport.filter(message as any)) {
          if (message.type === CrdtMessageType.PUT_COMPONENT) {
            PutComponentOperation.write(message.entityId, message.timestamp, message.componentId, message.data, buffer)
          } else if (message.type === CrdtMessageType.DELETE_COMPONENT) {
            DeleteComponent.write(message.entityId, component.componentId, message.timestamp, buffer)
          } else if (message.type === CrdtMessageType.APPEND_VALUE) {
            AppendValueOperation.write(message.entityId, message.timestamp, message.componentId, message.data, buffer)
          }
        }
        if (onProcessEntityComponentChange) {
          const rawValue =
            message.type === CrdtMessageType.PUT_COMPONENT || message.type === CrdtMessageType.APPEND_VALUE
              ? component.get(message.entityId)
              : undefined
          onProcessEntityComponentChange(message.entityId, message.type, component, rawValue)
        }
      }
      if (!quiet(entry, updates) && changed()) {
        list = remaining(list, at, (reached ??= new Set()))
        at = -1
      }
    }

    const { received, written } = core.flush(entitiesDeletedThisTick, buffer.toBinary())
    reportWrittenByCore(written)
    if (onProcessEntityComponentChange) {
      for (const entityId of entitiesDeletedThisTick) {
        onProcessEntityComponentChange(entityId, CrdtMessageType.DELETE_ENTITY)
      }
    }

    const reply = await received
    if (reply.byteLength && transport.onmessage) transport.onmessage(reply)
  }

  /**
   * Simple CRDT message broadcasting - no network-specific logic
   */
  async function sendMessages(entitiesDeletedThisTick: Entity[]) {
    if (core && transports.length === 1) {
      return sendMessagesThroughCore(core, entitiesDeletedThisTick)
    }
    const shared = entitiesSharedWithPeers()

    // Get messages from broadcast queue and component updates
    const crdtMessages = getMessages(broadcastMessages)
    const buffer = new ReadWriteByteBuffer()

    // whether the core writes its own components one by one as they are gone through here
    const holds = shared !== undefined && core?.hold !== undefined
    let list = components()
    let reached: Set<ComponentDefinition<unknown>> | undefined
    let told = core ? tellPending(core, holds) : 0
    // Generate CRDT messages from component updates
    for (let at = 0; at < list.length; at++) {
      const entry = list[at]
      // One the core writes that has nothing to tell has no changes to yield and nothing for
      // the core to write.
      if (told !== 0 && entry.told !== told && (entry.written ?? coreWrites(entry))) continue
      const component = entry.component
      const updates = component.getCrdtUpdates(shared)
      let ran = !quiet(entry, updates)
      for (const message of updates) {
        const offset = buffer.currentWriteOffset()
        // Only create messages if there's a transport that will handle it
        if (transports.some((t) => t.filter(message))) {
          if (message.type === CrdtMessageType.PUT_COMPONENT) {
            PutComponentOperation.write(message.entityId, message.timestamp, message.componentId, message.data, buffer)
          } else if (message.type === CrdtMessageType.DELETE_COMPONENT) {
            DeleteComponent.write(message.entityId, component.componentId, message.timestamp, buffer)
          } else if (message.type === CrdtMessageType.APPEND_VALUE) {
            AppendValueOperation.write(message.entityId, message.timestamp, message.componentId, message.data, buffer)
          }
          crdtMessages.push({
            ...message,
            messageBuffer: buffer.buffer().subarray(offset, buffer.currentWriteOffset())
          })
        }
        if (onProcessEntityComponentChange) {
          const rawValue =
            message.type === CrdtMessageType.PUT_COMPONENT || message.type === CrdtMessageType.APPEND_VALUE
              ? component.get(message.entityId)
              : undefined

          onProcessEntityComponentChange(message.entityId, message.type, component, rawValue)
        }
      }
      // Every other entity of a component the core writes, written by the core now: once the
      // entities peers are told of are written here, and before the next component is. An
      // `onChange` callback is then called between the same two components as without a core,
      // and what the scene changes while another transport's send is waited for is the next
      // tick's.
      if (holds && (entry.written ?? offered(entry, core!))) {
        reportWrittenByCore(core!.hold!(false, entry.id))
        ran = true
      }
      if (ran) {
        if (changed()) {
          list = remaining(list, at, (reached ??= new Set()))
          at = -1
        }
        if (told !== 0) told = tellPending(core!, false)
      }
    }

    // Handle deleted entities
    for (const entityId of entitiesDeletedThisTick) {
      const offset = buffer.currentWriteOffset()
      DeleteEntity.write(entityId, buffer)

      crdtMessages.push({
        type: CrdtMessageType.DELETE_ENTITY,
        entityId,
        messageBuffer: buffer.buffer().subarray(offset, buffer.currentWriteOffset())
      })

      onProcessEntityComponentChange && onProcessEntityComponentChange(entityId, CrdtMessageType.DELETE_ENTITY)
    }

    // Simple transport broadcasting - no network-specific transforms
    for (const transport of transports) {
      const transportBuffer = new ReadWriteByteBuffer()

      for (const message of crdtMessages) {
        // Avoid echo messages
        if (message.transportId === transports.indexOf(transport)) continue

        // Check if transport wants this message
        if (transport.filter(message)) {
          transportBuffer.writeBuffer(message.messageBuffer, false)
        }
      }

      if (shared && core && transport === coreTransport) {
        // what was written here goes after what the core writes for every other entity
        const { received, written } = core.flush([], transportBuffer.toBinary())
        reportWrittenByCore(written)
        const reply = await received
        if (reply.byteLength && transport.onmessage) transport.onmessage(reply)
      } else {
        await transport.send(transportBuffer.toBinary())
      }
    }
  }

  /**
   * @public
   * Add a transport to the crdt system
   */
  function addTransport(transport: Transport) {
    const id = transports.push(transport) - 1
    transport.onmessage = parseChunkMessage(id)
    // (a core that cannot be told what the bundle's SDK does, or cannot take an authoritative
    // put, is from before there were bundles of this SDK and is not taken: the engine then
    // runs as it does without one)
    const offered = transport.core
    if (!core && offered && acceptNativeCore && offered.builtWith && offered.force) {
      core = offered
      coreTransport = transport
      offered.builtWith(builtWith)
      engine.useNativeCore(core)
      if (core.receiving) {
        receiving = core.receiving
        coreTransportId = id
        receiving.start(networkEntity, syncComponents)
        // what other transports have brought before now comes first
        if (receivedMessages.length) receiving.mark(receivedMessages.length)
      }
    }
  }

  return {
    sendMessages,
    receiveMessages,
    addTransport
  }
}
