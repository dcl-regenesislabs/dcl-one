import { Entity, EntityState, MAX_U16 } from '../../engine/entity'
import type { ComponentDefinition } from '../../engine'
import { ComponentType } from '../../engine/component'
import { NO_UPDATES } from '../../engine/lww-element-set-component-definition'
import type { PreEngine } from '../../engine/types'
import { ReadWriteByteBuffer } from '../../serialization/ByteBuffer'
import {
  AppendValueOperation,
  CrdtMessageProtocol,
  DeleteComponentNetwork,
  DeleteEntityNetwork
} from '../../serialization/crdt'
import { DeleteComponent } from '../../serialization/crdt/deleteComponent'
import { DeleteEntity } from '../../serialization/crdt/deleteEntity'
import { PutComponentOperation } from '../../serialization/crdt/putComponent'
import { CrdtMessageType, CrdtMessageHeader, CrdtMessage } from '../../serialization/crdt/types'
import { BuiltWith, NativeCore, NativeReceiving, ReceiveMessage, Transport } from './types'
import { authoritativeCrdtSceneSystem } from './authoritative'
import { PutNetworkComponentOperation } from '../../serialization/crdt/network/putComponentNetwork'
import { componentNumberFromName } from '../../components/component-number'
import {
  NetworkEntity as defineNetworkEntity,
  NetworkParent as defineNetworkParent,
  Transform as defineTransform
} from '../../components'
import { INetowrkEntityType } from '../../components/types'
import * as networkUtils from '../../serialization/crdt/network/utils'

// NetworkMessages can only have a MAX_SIZE of 12kb. So we need to send it in chunks.
export const LIVEKIT_MAX_SIZE = 12

/**
 * @public
 */
export type OnChangeFunction = (
  entity: Entity,
  operation: CrdtMessageType,
  component?: ComponentDefinition<any>,
  componentValue?: any
) => void

/**
 * @internal
 */
export function crdtSceneSystem(
  engine: PreEngine,
  onProcessEntityComponentChange: OnChangeFunction | null,
  acceptNativeCore: boolean = false,
  builtWith?: BuiltWith
) {
  // an engine for a bundle of the SDK for scenes with an authoritative server has that SDK's
  // system, which has none of the components and none of the network logic below
  if (builtWith?.authoritativePuts) {
    return authoritativeCrdtSceneSystem(engine, onProcessEntityComponentChange, acceptNativeCore, builtWith)
  }
  const transports: Transport[] = []
  // the native core of the transport that brought one, when this engine takes it
  let core: NativeCore | undefined
  let coreTransport: Transport | undefined
  // the core, when it also keeps what the engine sends back and deals with what it can of it
  let receiving: NativeReceiving | undefined
  let coreTransportId = 0

  // Components that we used on this system
  const NetworkEntity = defineNetworkEntity(engine)
  const NetworkParent = defineNetworkParent(engine)
  const Transform = defineTransform(engine)
  // The other component that makes an entity one other peers know of. An engine has it only
  // once something asks for it, so it is looked for by number and never defined here.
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
      } else if (header.type === CrdtMessageType.DELETE_COMPONENT_NETWORK) {
        message = DeleteComponentNetwork.read(buffer)!
      } else if (header.type === CrdtMessageType.PUT_COMPONENT) {
        message = PutComponentOperation.read(buffer)!
      } else if (header.type === CrdtMessageType.PUT_COMPONENT_NETWORK) {
        message = PutNetworkComponentOperation.read(buffer)!
      } else if (header.type === CrdtMessageType.DELETE_ENTITY) {
        message = DeleteEntity.read(buffer)!
      } else if (header.type === CrdtMessageType.DELETE_ENTITY_NETWORK) {
        message = DeleteEntityNetwork.read(buffer)!
      } else if (header.type === CrdtMessageType.APPEND_VALUE) {
        message = AppendValueOperation.read(buffer)!
        // Unknown message, we skip it
      } else {
        // consume the message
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
   * Find the local entityId associated to the network component message.
   * It's a mapping Network -> to Local
   * If it's not a network message, return the entityId received by the message
   */
  function findNetworkId(msg: { entityId: Entity; networkId?: number }): {
    entityId: Entity
    network?: INetowrkEntityType
  } {
    const hasNetworkId = 'networkId' in msg

    if (hasNetworkId) {
      for (const [entityId, network] of engine.getEntitiesWith(NetworkEntity)) {
        if (network.networkId === msg.networkId && network.entityId === msg.entityId) {
          return { entityId, network }
        }
      }
    }

    return { entityId: msg.entityId }
  }

  /**
   * The entities the renderer reserves (the root, the player, the camera and the avatars) are
   * the renderer's to change: a message for one is taken only from a transport that says it
   * may change those (`allowReservedEntities`), which the renderer's does.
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
      // engine's to read as ever, or how many of the messages read here come next.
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
    let { entityId, network } = findNetworkId(msg)
    // We receive a new Entity. Create the localEntity and map it to the NetworkEntity component
    if (networkUtils.isNetworkMessage(msg) && !network) {
      entityId = engine.addEntity()
      network = { entityId: msg.entityId, networkId: msg.networkId }
      NetworkEntity.createOrReplace(entityId, network)
    }
    if (msg.type === CrdtMessageType.DELETE_ENTITY || msg.type === CrdtMessageType.DELETE_ENTITY_NETWORK) {
      // (a reserved entity is removed only by a transport that may change those)
      const isReserved = engine.entityContainer.getEntityState(entityId) === EntityState.Reserved
      if (isReserved && !isTrustedForReservedEntities(msg.transportId)) return
      entitiesShouldBeCleaned.push(entityId)
      broadcastMessages.push(msg)
    } else {
      const entityState = engine.entityContainer.getEntityState(entityId)

      // Skip updates from removed entityes
      if (entityState === EntityState.Removed) return

      // A message for a reserved entity from a transport that may not change those is dropped
      // before anything is made of it: its timestamp is not kept, and it is not passed on to
      // the other transports, the renderer's among them.
      if (entityState === EntityState.Reserved && !isTrustedForReservedEntities(msg.transportId)) return

      // Entities with unknown entities should update its entity state
      if (entityState === EntityState.Unknown) {
        engine.entityContainer.updateUsedEntity(entityId)
        // which removes every earlier version of the entity, with nothing said to its components
        if (entityId > MAX_U16) core?.input?.deleted()
      }
      // A core that receives deals with the engine's later messages for this entity itself:
      // those of a reserved entity only if the engine's transport is one that may change them.
      if (entityState !== EntityState.Reserved || isTrustedForReservedEntities(coreTransportId)) {
        receiving?.used(entityId)
      }

      const component = engine.getComponentOrNull(msg.componentId)

      /* istanbul ignore else */
      if (component) {
        if (
          msg.type === CrdtMessageType.PUT_COMPONENT &&
          component.componentId === Transform.componentId &&
          NetworkEntity.has(entityId) &&
          NetworkParent.has(entityId)
        ) {
          msg.data = networkUtils.fixTransformParent(msg)
        }
        const [conflictMessage, value] = component.updateFromCrdt({ ...msg, entityId })
        if (!conflictMessage) {
          // Add message to transport queue to be processed by others transports
          broadcastMessages.push(msg)
          onProcessEntityComponentChange && onProcessEntityComponentChange(entityId, msg.type, component, value)
        }
      } else {
        // TODO: test this line, it is fundammental to make the editor work
        broadcastMessages.push(msg)
      }
    }
  }

  /**
   * With a native core and nothing but its transport to feed, the core writes and sends the
   * components it has taken, and only the rest are written here. Entities known to other
   * peers are the one thing the core's transport needs rewritten, so they rule this out.
   */
  function coreSendsAlone() {
    if (!core || transports.length !== 1) return false
    for (const _ of NetworkEntity.iterator()) return false
    return true
  }

  /**
   * With the SDK's own network transport beside the core's, the entities other peers know
   * about are the only ones both transports are told of, and the only ones whose messages are
   * rewritten on the way. Those are written out here as before, and the core sends the rest.
   * Any other kind of transport may want every message, so then there is no such split.
   */
  function entitiesSharedWithPeers(): Set<Entity> | undefined {
    if (!core || transports.some((transport) => transport !== coreTransport && transport.type !== 'network')) {
      return undefined
    }
    const shared = new Set<Entity>()
    for (const [entity] of NetworkEntity.iterator()) shared.add(entity)
    const SyncComponents = engine.getComponentOrNull(syncComponents)
    if (SyncComponents) for (const [entity] of SyncComponents.iterator()) shared.add(entity)
    return shared
  }

  /**
   * The engine's components as they are gone through each tick, in the engine's order. Nearly
   * all of them are the core's to write and have nothing to tell in a given tick, so what is
   * known of each is kept here, and one of those is passed over without being asked anything.
   */
  type Listed = {
    component: ComponentDefinition<unknown>
    id: number
    growOnly: boolean
    // Whether the core writes it. Undefined until it has been offered the core where it
    // always was (`offered`), and for as long as the answer could still be another.
    written: boolean | undefined
    // the last telling it had something to tell at (`tellPending`)
    told: number
  }
  let listed: Listed[] = []
  let listedById = new Map<number, Listed>()
  let listedVersion = -1
  let tellings = 0

  function components(): Listed[] {
    const version = engine.componentsVersion()
    if (version !== listedVersion) {
      const before = listedById
      listed = []
      listedById = new Map()
      for (const component of engine.componentsIter()) {
        const id = component.componentId
        const kept = before.get(id)
        const entry =
          kept?.component === component
            ? kept
            : {
                component,
                id,
                growOnly: component.componentType === ComponentType.GrowOnlyValueSet,
                written: undefined,
                told: 0
              }
        listed.push(entry)
        listedById.set(id, entry)
      }
      listedVersion = version
    }
    return listed
  }

  /**
   * Something of a scene's ran while the components were gone through and defined a component
   * or took one away (`engine.componentsVersion()` is no longer `listedVersion`): the
   * components still to come, as the engine's own iterator would go on to them. `at` is the
   * place in `list` of the one just dealt with, and `reached` is the caller's for one going
   * through, to which those before it are added.
   */
  function remaining(list: Listed[], at: number, reached: Set<ComponentDefinition<unknown>>): Listed[] {
    for (let before = 0; before <= at; before++) reached.add(list[before].component)
    return components().filter((entry) => !reached.has(entry.component))
  }

  /**
   * Offer the component the core, where it has always been offered it, and say whether the
   * core writes it. Once it does, it always does. A core that keeps the stores is offered a
   * component once, so its no is as lasting; any other is asked again each tick, as it was.
   */
  function offered(entry: Listed, core: NativeCore): boolean {
    if (entry.written !== undefined) return entry.written
    const written = !!entry.component.__useNativeCore?.(core)
    if (written || core.store) entry.written = written
    return written
  }

  // Whether the core is known to write the component, without offering it the core.
  function coreWrites(entry: Listed): boolean {
    if (entry.written === undefined && !entry.growOnly && entry.component.__nativeCore?.()) {
      entry.written = true
    }
    return entry.written === true
  }

  /**
   * Ask the core which of the components it writes have anything to tell, and mark those. The
   * answer is the mark, and 0 from a core that cannot say: every component is then asked.
   * It is asked again after anything of a scene's may have run, which can change the answer.
   */
  function tellPending(core: NativeCore, holding: boolean): number {
    if (!core.pending) return 0
    tellings += 1
    for (const id of core.pending(holding)) {
      const entry = listedById.get(id)
      if (entry) entry.told = tellings
    }
    return tellings
  }

  // Whether asking a component the core does not write for its changes ran nothing of a
  // scene's: it said it had none, in a way that needed none of its values looked at.
  function quiet(entry: Listed, updates: Iterable<unknown>): boolean {
    return updates === NO_UPDATES || (entry.growOnly && Array.isArray(updates) && updates.length === 0)
  }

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
      if (!quiet(entry, updates) && engine.componentsVersion() !== listedVersion) {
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
   * Iterates the dirty map and generates crdt messages to be send
   */
  async function sendMessages(entitiesDeletedThisTick: Entity[]) {
    if (core && coreSendsAlone()) {
      return sendMessagesThroughCore(core, entitiesDeletedThisTick)
    }
    const shared = entitiesSharedWithPeers()

    // CRDT Messages will be the merge between the recieved transport messages and the new crdt messages
    const crdtMessages = getMessages(broadcastMessages)
    const buffer = new ReadWriteByteBuffer()

    // whether the core writes its own components one by one as they are gone through here
    const holds = shared !== undefined && core?.hold !== undefined
    let list = components()
    let reached: Set<ComponentDefinition<unknown>> | undefined
    let told = core ? tellPending(core, holds) : 0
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
        // Avoid creating messages if there is no transport that will handle it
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
        if (engine.componentsVersion() !== listedVersion) {
          list = remaining(list, at, (reached ??= new Set()))
          at = -1
        }
        if (told !== 0) told = tellPending(core!, false)
      }
    }

    // After all updates, I execute the DeletedEntity messages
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

    // Send CRDT messages to transports
    const transportBuffer = new ReadWriteByteBuffer()
    for (const index in transports) {
      const __NetworkMessagesBuffer: Uint8Array[] = []

      const transportIndex = Number(index)
      const transport = transports[transportIndex]
      const isRendererTransport = transport.type === 'renderer'
      const isNetworkTransport = transport.type === 'network'

      // Reset Buffer for each Transport
      transportBuffer.resetBuffer()
      const buffer = new ReadWriteByteBuffer()

      // Then we send all the new crdtMessages that the transport needs to process
      for (const message of crdtMessages) {
        // Avoid echo messages
        if (message.transportId === transportIndex) continue

        // Redundant message for the transport
        if (!transport.filter(message)) continue

        // Check if adding this message would exceed the size limit
        const currentBufferSize = transportBuffer.toBinary().byteLength
        const messageSize = message.messageBuffer.byteLength

        if (isNetworkTransport && (currentBufferSize + messageSize) / 1024 > LIVEKIT_MAX_SIZE) {
          // If the current buffer has content, save it as a chunk
          if (currentBufferSize > 0) {
            __NetworkMessagesBuffer.push(transportBuffer.toCopiedBinary())
            transportBuffer.resetBuffer()
          }

          // If the message itself is larger than the limit, we need to handle it specially
          // For now, we'll skip it to prevent infinite loops
          if (messageSize / 1024 > LIVEKIT_MAX_SIZE) {
            console.error(`Message too large (${messageSize} bytes), skipping message for entity ${message.entityId}`)
            continue
          }
        }
        const { entityId } = findNetworkId(message)

        const transformNeedsFix =
          'componentId' in message &&
          message.componentId === Transform.componentId &&
          Transform.has(entityId) &&
          NetworkParent.has(entityId) &&
          NetworkEntity.has(entityId)

        // If there was a LOCAL change in the transform. Add the parent to that transform
        if (isRendererTransport && message.type === CrdtMessageType.PUT_COMPONENT && transformNeedsFix) {
          const parent = findNetworkId(NetworkParent.get(entityId))
          const transformData = networkUtils.fixTransformParent(message, Transform.get(entityId), parent.entityId)
          const offset = buffer.currentWriteOffset()
          PutComponentOperation.write(entityId, message.timestamp, message.componentId, transformData, buffer)
          transportBuffer.writeBuffer(buffer.buffer().subarray(offset, buffer.currentWriteOffset()), false)
          continue
        }

        if (isRendererTransport && networkUtils.isNetworkMessage(message)) {
          // If it's the renderer transport and its a NetworkMessage, we need to fix the entityId field and convert it to a known Message.
          // PUT_NETWORK_COMPONENT -> PUT_COMPONENT
          let transformData: Uint8Array = 'data' in message ? message.data : new Uint8Array()
          if (transformNeedsFix) {
            const parent = findNetworkId(NetworkParent.get(entityId))
            transformData = networkUtils.fixTransformParent(message, Transform.get(entityId), parent.entityId)
          }
          networkUtils.networkMessageToLocal(
            { ...message, data: transformData } as any,
            entityId,
            buffer,
            transportBuffer
          )
          // Iterate the next message
          continue
        }

        // If its a network transport and its a PUT_COMPONENT that has a NetworkEntity component, we need to send this message
        // through comms with the EntityID and NetworkID from ther NetworkEntity so everyone can recieve this message and map to their custom entityID.
        if (isNetworkTransport && !networkUtils.isNetworkMessage(message)) {
          const networkData = NetworkEntity.getOrNull(message.entityId)
          // If it has networkData convert the message to PUT_NETWORK_COMPONENT.
          if (networkData) {
            networkUtils.localMessageToNetwork(message, networkData, buffer, transportBuffer)
            // Iterate the next message
            continue
          }
        }
        // Common message
        transportBuffer.writeBuffer(message.messageBuffer, false)
      }

      if (isNetworkTransport && transportBuffer.currentWriteOffset()) {
        __NetworkMessagesBuffer.push(transportBuffer.toBinary())
      }
      const message = isNetworkTransport ? __NetworkMessagesBuffer : transportBuffer.toBinary()
      if (shared && core && transport === coreTransport) {
        // what was written here goes after what the core writes for every other entity
        const { received, written } = core.flush([], message as Uint8Array)
        reportWrittenByCore(written)
        const reply = await received
        if (reply.byteLength && transport.onmessage) transport.onmessage(reply)
      } else {
        await transport.send(message)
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
    if (!core && transport.core && acceptNativeCore) {
      core = transport.core
      coreTransport = transport
      engine.useNativeCore(core)
      if (core.receiving) {
        receiving = core.receiving
        coreTransportId = id
        receiving.start(NetworkEntity.componentId, syncComponents)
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
