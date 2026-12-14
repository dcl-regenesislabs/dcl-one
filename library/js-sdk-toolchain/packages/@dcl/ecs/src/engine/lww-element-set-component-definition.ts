import type { ISchema } from '../schemas'
import type { ByteBuffer } from '../serialization/ByteBuffer'
import { ReadWriteByteBuffer } from '../serialization/ByteBuffer'
import type {
  PutComponentMessageBody,
  DeleteComponentMessageBody,
  CrdtMessageBody,
  PutNetworkComponentMessageBody,
  DeleteComponentNetworkMessageBody,
  AuthoritativePutComponentMessageBody
} from '../serialization/crdt'
import {
  ProcessMessageResultType,
  CrdtMessageType,
  PutComponentOperation,
  DeleteComponent
} from '../serialization/crdt'
import type { BuiltWith, NativeCore, NativeTable } from '../systems/crdt/types'
import { dataCompare } from '../systems/crdt/utils'
import type { LastWriteWinElementSetComponentDefinition, ValidateCallback } from './component'
import { ComponentType } from './component'
import type { Entity } from './entity'
import type { DeepReadonly } from './readonly'
import { deepReadonly } from './readonly'

/**
 * What a component with nothing changed has to say of its changes: nothing of a scene's ran
 * to find that out.
 * @internal
 */
export const NO_UPDATES: Iterable<CrdtMessageBody> = Object.freeze([] as CrdtMessageBody[])

// The dump clears the full scratch buffer for each entity, so a buffer that one large value made grow above this
// size is not kept for the next entity. The start size of a `ReadWriteByteBuffer` is below it.
const MAX_RETAINED_SCRATCH_BYTES = 16 * 1024

export function incrementTimestamp(entity: Entity, timestamps: Map<Entity, number>): number {
  const newTimestamp = (timestamps.get(entity) || 0) + 1
  timestamps.set(entity, newTimestamp)
  return newTimestamp
}

export function createDumpLwwFunctionFromCrdt(
  componentId: number,
  timestamps: Map<Entity, number>,
  schema: Pick<ISchema<any>, 'serialize' | 'deserialize'>,
  data: Map<Entity, unknown>
) {
  return function dumpCrdtState(buffer: ByteBuffer, filterEntity?: (entity: Entity) => boolean) {
    let scratch: ReadWriteByteBuffer | undefined
    for (const [entity, timestamp] of timestamps) {
      if (filterEntity) {
        if (!filterEntity(entity)) continue
      }
      if (data.has(entity)) {
        const it = data.get(entity)!
        if (!scratch) {
          scratch = new ReadWriteByteBuffer()
        } else {
          // The full buffer, not only the bytes before the write offset: a schema can write at any offset and can
          // reserve bytes that it does not write, and those bytes are zero in a new buffer.
          scratch.buffer().fill(0)
          scratch.resetBuffer()
        }
        schema.serialize(it, scratch)
        PutComponentOperation.write(entity, timestamp, componentId, scratch.toBinary(), buffer)
        if (scratch.buffer().byteLength > MAX_RETAINED_SCRATCH_BYTES) {
          scratch = undefined
        }
      } else {
        DeleteComponent.write(entity, componentId, timestamp, buffer)
      }
    }
  }
}

const __GLOBAL_ENTITY = '__GLOBAL_ENTITY' as any as Entity

export function createCrdtRuleValidator(
  timestamps: Map<Entity, number>,
  schema: Pick<ISchema<any>, 'serialize' | 'deserialize'>,
  data: Map<Entity, unknown>,
  _lastSentData: Map<Entity, Uint8Array>
) {
  /**
   * Shared CRDT conflict resolution logic
   * @public
   */
  function crdtRuleForCurrentState(
    message:
      | PutComponentMessageBody
      | DeleteComponentMessageBody
      | PutNetworkComponentMessageBody
      | DeleteComponentNetworkMessageBody
  ): ProcessMessageResultType {
    const { entityId, timestamp } = message
    const currentTimestamp = timestamps.get(entityId as Entity)

    // The received message is > than our current value, update our state.components.
    if (currentTimestamp === undefined || currentTimestamp < timestamp) {
      return ProcessMessageResultType.StateUpdatedTimestamp
    }

    // Outdated Message. Resend our state message through the wire.
    if (currentTimestamp > timestamp) {
      // console.log('2', currentTimestamp, timestamp)
      return ProcessMessageResultType.StateOutdatedTimestamp
    }

    // Deletes are idempotent
    if (message.type === CrdtMessageType.DELETE_COMPONENT && !data.has(entityId)) {
      return ProcessMessageResultType.NoChanges
    }

    let currentDataGreater = 0

    if (data.has(entityId)) {
      const writeBuffer = new ReadWriteByteBuffer()
      schema.serialize(data.get(entityId)!, writeBuffer)
      currentDataGreater = dataCompare(writeBuffer.toBinary(), (message as any).data || null)
    } else {
      currentDataGreater = dataCompare(null, (message as any).data)
    }

    // Same data, same timestamp. Weirdo echo message.
    // console.log('3', currentDataGreater, writeBuffer.toBinary(), (message as any).data || null)
    if (currentDataGreater === 0) {
      return ProcessMessageResultType.NoChanges
    } else if (currentDataGreater > 0) {
      // Current data is greater
      return ProcessMessageResultType.StateOutdatedData
    } else {
      // Curent data is lower
      return ProcessMessageResultType.StateUpdatedData
    }
  }

  return crdtRuleForCurrentState
}

export function createForceUpdateLwwFromCrdt(
  componentId: number,
  timestamps: Map<Entity, number>,
  schema: Pick<ISchema<any>, 'serialize' | 'deserialize'>,
  data: Map<Entity, unknown>
) {
  /**
   * Force update component state regardless of timestamp - used for server authoritative messages
   */
  return (msg: AuthoritativePutComponentMessageBody): [null, any] => {
    const buffer = new ReadWriteByteBuffer(msg.data)
    const deserializedValue = schema.deserialize(buffer)

    data.set(msg.entityId, deserializedValue)
    timestamps.set(msg.entityId, msg.timestamp)

    return [null, deserializedValue]
  }
}

export function createUpdateLwwFromCrdt(
  componentId: number,
  timestamps: Map<Entity, number>,
  schema: Pick<ISchema<any>, 'serialize' | 'deserialize'>,
  data: Map<Entity, unknown>,
  lastSentData: Map<Entity, Uint8Array>,
  // A value that arrives is not kept as what was last sent (`BuiltWith.authoritativePuts`): the
  // same value set here afterwards is then sent, where otherwise it is the value the others have.
  receivedIsNotSent: boolean = false
) {
  /**
   * Process the received message only if the lamport number recieved is higher
   * than the stored one. If its lower, we spread it to the network to correct the peer.
   * If they are equal, the bigger raw data wins.

    * Returns the recieved data if the lamport number was bigger than ours.
    * If it was an outdated message, then we return void
    * @public
    */
  const crdtRuleForCurrentState = createCrdtRuleValidator(timestamps, schema, data, lastSentData)

  return (msg: CrdtMessageBody): [null | PutComponentMessageBody | DeleteComponentMessageBody, any] => {
    /* istanbul ignore next */
    if (
      msg.type !== CrdtMessageType.PUT_COMPONENT &&
      msg.type !== CrdtMessageType.PUT_COMPONENT_NETWORK &&
      msg.type !== CrdtMessageType.DELETE_COMPONENT &&
      msg.type !== CrdtMessageType.DELETE_COMPONENT_NETWORK
    )
      /* istanbul ignore next */
      return [null, data.get(msg.entityId)]

    const action = crdtRuleForCurrentState(msg)
    const entity = msg.entityId as Entity
    switch (action) {
      case ProcessMessageResultType.StateUpdatedData:
      case ProcessMessageResultType.StateUpdatedTimestamp: {
        timestamps.set(entity, msg.timestamp)

        if (msg.type === CrdtMessageType.PUT_COMPONENT || msg.type === CrdtMessageType.PUT_COMPONENT_NETWORK) {
          const buf = new ReadWriteByteBuffer(msg.data!)
          data.set(entity, schema.deserialize(buf))
          if (receivedIsNotSent) {
            lastSentData.delete(entity)
          } else {
            lastSentData.set(entity, new Uint8Array(msg.data!))
          }
        } else {
          data.delete(entity)
          lastSentData.delete(entity)
        }

        return [null, data.get(entity)]
      }
      case ProcessMessageResultType.StateOutdatedTimestamp:
      case ProcessMessageResultType.StateOutdatedData: {
        if (data.has(entity)) {
          const writeBuffer = new ReadWriteByteBuffer()
          schema.serialize(data.get(entity)!, writeBuffer)

          return [
            {
              type: CrdtMessageType.PUT_COMPONENT,
              componentId,
              data: writeBuffer.toBinary(),
              entityId: entity,
              timestamp: timestamps.get(entity)!
            } as PutComponentMessageBody,
            data.get(entity)
          ]
        } else {
          return [
            {
              type: CrdtMessageType.DELETE_COMPONENT,
              componentId,
              entityId: entity,
              timestamp: timestamps.get(entity)!
            } as DeleteComponentMessageBody,
            undefined
          ]
        }
      }
    }

    return [null, data.get(entity)]
  }
}

export function createGetCrdtMessagesForLww(
  componentId: number,
  timestamps: Map<Entity, number>,
  dirtyIterator: Set<Entity>,
  schema: Pick<ISchema<any>, 'serialize'>,
  data: Map<Entity, unknown>,
  lastSentData: Map<Entity, Uint8Array>
) {
  return function* () {
    const writeBuffer = new ReadWriteByteBuffer()
    for (const entity of dirtyIterator) {
      if (data.has(entity)) {
        writeBuffer.resetBuffer()
        schema.serialize(data.get(entity)!, writeBuffer)

        // Compare against last-sent snapshot using the zero-copy subarray view.
        // Only allocate a copy when bytes actually differ.
        const previousBytes = lastSentData.get(entity)
        if (previousBytes && dataCompare(writeBuffer.toBinary(), previousBytes) === 0) {
          continue
        }

        const currentBytes = writeBuffer.toCopiedBinary()
        const newTimestamp = incrementTimestamp(entity, timestamps)
        lastSentData.set(entity, currentBytes)

        const msg: PutComponentMessageBody = {
          type: CrdtMessageType.PUT_COMPONENT,
          componentId,
          entityId: entity,
          data: currentBytes,
          timestamp: newTimestamp
        }

        yield msg
      } else {
        lastSentData.delete(entity)
        const newTimestamp = incrementTimestamp(entity, timestamps)

        const msg: DeleteComponentMessageBody = {
          type: CrdtMessageType.DELETE_COMPONENT,
          componentId,
          entityId: entity,
          timestamp: newTimestamp
        }

        yield msg
      }
    }
    dirtyIterator.clear()
  }
}

/**
 * @internal
 */
export function createComponentDefinitionFromSchema<T>(
  componentName: string,
  componentId: number,
  schema: ISchema<T>,
  builtWith?: BuiltWith
): LastWriteWinElementSetComponentDefinition<T> {
  let data = new Map<Entity, T>()
  let dirtyIterator = new Set<Entity>()
  const timestamps = new Map<Entity, number>()
  const lastSentData = new Map<Entity, Uint8Array>()
  const onChangeCallbacks = new Map<Entity, ((data: T | undefined) => void)[]>()
  const validateCallbacks = new Map<Entity, ValidateCallback<T>>()
  // the engine is for a bundle of an SDK that does not keep a value that arrives as last sent
  const receivedIsNotSent = builtWith?.authoritativePuts === true

  // With a native core, `timestamps` and `lastSentData` above stay empty: the core has both,
  // and writes the values itself. Dropping an entity's last-sent bytes becomes a note in
  // `resend`, which the core reads when it next looks at the component.
  let core: NativeCore | undefined
  let resend = new Set<Entity>()
  function forgetLastSent(entity: Entity) {
    if (core) {
      resend.add(entity)
    } else {
      lastSentData.delete(entity)
    }
  }

  // A core that renders the user interface writes the UI entities' values of this component
  // itself and holds them as bytes. Looking one up asks the core, and decodes what it has.
  let coreHoldsValues = false
  function heldByCore(entity: Entity): Uint8Array | undefined {
    return coreHoldsValues ? core!.bytes(componentId, entity) : undefined
  }

  let getCrdtUpdates = createGetCrdtMessagesForLww(componentId, timestamps, dirtyIterator, schema, data, lastSentData)
  let updateFromCrdt = createUpdateLwwFromCrdt(componentId, timestamps, schema, data, lastSentData, receivedIsNotSent)
  let forceUpdateFromCrdt = createForceUpdateLwwFromCrdt(componentId, timestamps, schema, data)
  let dryRunUpdateFromCrdt = createCrdtRuleValidator(timestamps, schema, data, lastSentData)
  let dumpCrdtStateToBuffer = createDumpLwwFunctionFromCrdt(componentId, timestamps, schema, data)

  // A native core that keeps the stores (`NativeStore`) has this component's values and its
  // changed entities in tables of its own. `data`, `dirtyIterator` and `resend` above are then
  // those tables, which are a `Map` and two `Set`s as far as anything here uses one, so
  // everything below runs over them as it is. The accessors a scene calls most ask the table
  // first, which answers with what the code after it would have.
  let native: NativeTable | undefined
  // what the table's `get` says for an entity whose answer is not the table's to give
  let absent: unknown
  // the core was offered the store and did not take it
  let storeRefused = false
  // The core is of a scene built with an SDK that sent every component taken to be changed,
  // changed or not (`NativeCore.sendTouched`): taking one forgets what was last sent of it.
  let sendTouched = false
  function useNativeStore(offered: NativeCore, kind: string | undefined): boolean {
    const taken = offered.store!.take(componentId, kind, data, dirtyIterator, definition, deepReadonly)
    if (!taken) {
      storeRefused = true
      return false
    }
    native = taken
    absent = offered.store!.absent
    data = taken.data as Map<Entity, T>
    dirtyIterator = taken.dirty as Set<Entity>
    resend = taken.resend as Set<Entity>
    getCrdtUpdates = createGetCrdtMessagesForLww(componentId, timestamps, dirtyIterator, schema, data, lastSentData)
    updateFromCrdt = createUpdateLwwFromCrdt(componentId, timestamps, schema, data, lastSentData, receivedIsNotSent)
    forceUpdateFromCrdt = createForceUpdateLwwFromCrdt(componentId, timestamps, schema, data)
    dryRunUpdateFromCrdt = createCrdtRuleValidator(timestamps, schema, data, lastSentData)
    dumpCrdtStateToBuffer = createDumpLwwFunctionFromCrdt(componentId, timestamps, schema, data)
    return taken.written
  }

  function* iterateValues(): Iterable<[Entity, T]> {
    for (const [entity, component] of data) {
      yield [entity, component]
    }
  }
  function* iterateDirty(): Iterable<Entity> {
    for (const entity of dirtyIterator) {
      yield entity
    }
  }

  function updateFromCrdtWithCore(
    core: NativeCore,
    msg: CrdtMessageBody
  ): [null | PutComponentMessageBody | DeleteComponentMessageBody, any] {
    const put = msg.type === CrdtMessageType.PUT_COMPONENT || msg.type === CrdtMessageType.PUT_COMPONENT_NETWORK
    /* istanbul ignore next */
    if (!put && msg.type !== CrdtMessageType.DELETE_COMPONENT && msg.type !== CrdtMessageType.DELETE_COMPONENT_NETWORK)
      return [null, data.get(msg.entityId)]

    const entity = msg.entityId as Entity
    const [action, timestamp, current] = core.receive(
      componentId,
      put,
      entity,
      msg.timestamp,
      put ? (msg as PutComponentMessageBody).data : undefined
    )
    if (action === 1) {
      if (put) {
        data.set(entity, schema.deserialize(new ReadWriteByteBuffer((msg as PutComponentMessageBody).data)))
        // (a core that was told what the bundle's SDK does has left what was last sent alone)
        if (receivedIsNotSent) forgetLastSent(entity)
      } else {
        data.delete(entity)
      }
    } else if (action === 2) {
      return current
        ? [
            {
              type: CrdtMessageType.PUT_COMPONENT,
              componentId,
              data: current,
              entityId: entity,
              timestamp: timestamp!
            } as PutComponentMessageBody,
            data.get(entity)
          ]
        : [
            {
              type: CrdtMessageType.DELETE_COMPONENT,
              componentId,
              entityId: entity,
              timestamp: timestamp!
            } as DeleteComponentMessageBody,
            undefined
          ]
    }
    return [null, data.get(entity)]
  }

  // The entity's timestamp, when a core has them. Asked for by what the SDK's own code outside
  // the engine does once in a while (`__dry_run_updateFromCrdt`, `getCrdtState`), so found
  // among all of them, as a dump finds them.
  function timestampWithCore(core: NativeCore, entity: Entity): number | undefined {
    for (const [stamped, timestamp] of core.timestamps(componentId)) {
      if (stamped === entity) return timestamp
    }
    return undefined
  }

  // The rule of `createCrdtRuleValidator` over what a core has: its timestamp for the entity,
  // and for the value's bytes what it would write now, which is what it compares a message
  // that arrives with (`NativeCore.receive`).
  function dryRunUpdateFromCrdtWithCore(core: NativeCore, message: CrdtMessageBody): ProcessMessageResultType {
    const { entityId, timestamp } = message as PutComponentMessageBody
    const currentTimestamp = timestampWithCore(core, entityId)
    if (currentTimestamp === undefined || currentTimestamp < timestamp) {
      return ProcessMessageResultType.StateUpdatedTimestamp
    }
    if (currentTimestamp > timestamp) {
      return ProcessMessageResultType.StateOutdatedTimestamp
    }
    const current = core.bytes(componentId, entityId)
    if (message.type === CrdtMessageType.DELETE_COMPONENT && !current) {
      return ProcessMessageResultType.NoChanges
    }
    const currentDataGreater = current
      ? dataCompare(current, (message as any).data || null)
      : dataCompare(null, (message as any).data)
    if (currentDataGreater === 0) {
      return ProcessMessageResultType.NoChanges
    } else if (currentDataGreater > 0) {
      return ProcessMessageResultType.StateOutdatedData
    } else {
      return ProcessMessageResultType.StateUpdatedData
    }
  }

  const definition: LastWriteWinElementSetComponentDefinition<T> = {
    get componentId() {
      return componentId
    },
    get componentName() {
      return componentName
    },
    get componentType() {
      // a getter is used here to prevent accidental changes
      return ComponentType.LastWriteWinElementSet as const
    },
    schema,
    has(entity: Entity): boolean {
      if (native) return native.has(entity)
      return data.has(entity) || heldByCore(entity) !== undefined
    },
    deleteFrom(entity: Entity, markAsDirty = true): T | null {
      // Presence, not truthiness: a component defined from a primitive schema can
      // legitimately hold 0, false or an empty string, and deleting one must still
      // return the value that was there.
      const had = data.has(entity)
      const component = data.get(entity)
      if (data.delete(entity) && markAsDirty) {
        dirtyIterator.add(entity)
      }
      forgetLastSent(entity)
      return had ? (component as T) : null
    },
    entityDeleted(entity: Entity, markAsDirty: boolean): void {
      if (data.delete(entity) && markAsDirty) {
        dirtyIterator.add(entity)
      }
      forgetLastSent(entity)
    },
    getOrNull(entity: Entity): DeepReadonly<T> | null {
      if (native) {
        const value = native.getOrNull(entity)
        if (value !== absent) return value as DeepReadonly<T> | null
      }
      // Presence, not truthiness: a component defined from a primitive schema
      // can legitimately hold 0, false or an empty string.
      if (!data.has(entity)) {
        const held = heldByCore(entity)
        return held ? deepReadonly(schema.deserialize(new ReadWriteByteBuffer(held))) : null
      }
      return deepReadonly(data.get(entity) as T)
    },
    get(entity: Entity): DeepReadonly<T> {
      if (native) {
        const value = native.get(entity)
        if (value !== absent) return value as DeepReadonly<T>
      }
      if (!data.has(entity)) {
        const held = heldByCore(entity)
        if (held) return deepReadonly(schema.deserialize(new ReadWriteByteBuffer(held)))
        throw new Error(`[getFrom] Component ${componentName} for entity #${entity} not found`)
      }
      return deepReadonly(data.get(entity) as T)
    },
    create(entity: Entity, value?: T): T {
      if (data.has(entity)) {
        throw new Error(`[create] Component ${componentName} for ${entity} already exists`)
      }
      const usedValue =
        value === undefined ? schema.create() : schema.extend ? schema.extend(value as DeepReadonly<T>) : value
      data.set(entity, usedValue)
      dirtyIterator.add(entity)
      return usedValue
    },
    createOrReplace(entity: Entity, value?: T): T {
      const usedValue =
        value === undefined ? schema.create() : schema.extend ? schema.extend(value as DeepReadonly<T>) : value
      data.set(entity, usedValue!)
      dirtyIterator.add(entity)
      forgetLastSent(entity)
      return usedValue!
    },
    getMutableOrNull(entity: Entity): T | null {
      if (native) {
        const value = native.getMutableOrNull(entity) as T | null
        if (sendTouched && value !== null) forgetLastSent(entity)
        return value
      }
      // Presence, not truthiness, so a falsy primitive value is still mutable.
      if (!data.has(entity)) {
        return null
      }
      dirtyIterator.add(entity)
      if (sendTouched) forgetLastSent(entity)
      return data.get(entity) as T
    },
    getOrCreateMutable(entity: Entity, value?: T): T {
      // Presence, not truthiness: a stored 0/false/'' must not be treated as absent,
      // which would send this through create() and throw "already exists".
      if (!data.has(entity)) {
        return this.create(entity, value)
      } else {
        dirtyIterator.add(entity)
        if (sendTouched) forgetLastSent(entity)
        return data.get(entity) as T
      }
    },
    getMutable(entity: Entity): T {
      const component = this.getMutableOrNull(entity)
      if (component === null) {
        throw new Error(`[mutable] Component ${componentName} for ${entity} not found`)
      }
      return component
    },
    iterator(): Iterable<[Entity, T]> {
      if (native) return native.iterator() as Iterable<[Entity, T]>
      return iterateValues()
    },
    dirtyIterator(): Iterable<Entity> {
      if (native) return native.dirtyIterator() as Iterable<Entity>
      return iterateDirty()
    },
    getCrdtUpdates(only) {
      if (core) return core.updates(componentId, only)
      // With more than one transport every component is asked every tick, and nearly all have
      // nothing changed, which a core's table says without anything being made to find out.
      if (native?.unchanged?.()) return NO_UPDATES
      return getCrdtUpdates()
    },
    updateFromCrdt(msg) {
      return core ? updateFromCrdtWithCore(core, msg) : updateFromCrdt(msg)
    },
    __forceUpdateFromCrdt(msg) {
      const forced = msg as AuthoritativePutComponentMessageBody
      if (!core) return forceUpdateFromCrdt(forced)
      // the same with a core, which has the timestamps: the value is read and stored here
      const value = schema.deserialize(new ReadWriteByteBuffer(forced.data))
      data.set(forced.entityId, value)
      core.force!(componentId, forced.entityId, forced.timestamp, forced.data)
      return [null, value]
    },
    __dry_run_updateFromCrdt(msg) {
      return core ? dryRunUpdateFromCrdtWithCore(core, msg) : dryRunUpdateFromCrdt(msg as PutComponentMessageBody)
    },
    dumpCrdtStateToBuffer(buffer, filterEntity) {
      if (!core) return dumpCrdtStateToBuffer(buffer, filterEntity)
      createDumpLwwFunctionFromCrdt(
        componentId,
        new Map(core.timestamps(componentId) as [Entity, number][]),
        schema,
        data
      )(buffer, filterEntity)
    },
    validateBeforeChange(entityOrCb: Entity | ValidateCallback<T>, cb?: ValidateCallback<T>): void {
      if (arguments.length === 1) {
        // Second overload: just callback (global validation)
        validateCallbacks.set(__GLOBAL_ENTITY, entityOrCb as ValidateCallback<T>)
      } else {
        if (cb) {
          validateCallbacks.set(entityOrCb as Entity, cb)
        }
      }
    },
    __run_validateBeforeChange(entity, newValue, senderAddress, createdBy): boolean {
      const cb = entity && validateCallbacks.get(entity)
      const globalCb = validateCallbacks.get(__GLOBAL_ENTITY)
      const currentValue = data.get(entity)

      const value = { entity, currentValue, newValue, senderAddress, createdBy }

      const globalResult = globalCb?.(value) ?? true
      const entityResult = (globalResult && cb?.(value)) ?? true

      return globalResult && entityResult
    },
    getCrdtState(entity: Entity): { data: Uint8Array; timestamp: number } | null {
      const componentData = data.get(entity)
      // (a core that writes the component has the timestamps)
      const timestamp = core ? timestampWithCore(core, entity) : timestamps.get(entity)

      if (componentData && timestamp !== undefined) {
        const buffer = new ReadWriteByteBuffer()
        schema.serialize(deepReadonly(componentData), buffer)
        return { data: buffer.toBinary(), timestamp }
      }

      return null
    },
    onChange(entity, cb) {
      const cbs = onChangeCallbacks.get(entity) ?? []
      cbs.push(cb)
      onChangeCallbacks.set(entity, cbs)
      core?.notify(componentId)
    },
    __useNativeCore(offered) {
      sendTouched = offered.sendTouched === true
      const description = schema.jsonSchema as { serializationType?: string; protocolBuffer?: string }
      const kind =
        description.serializationType === 'transform'
          ? 'transform'
          : description.serializationType === 'protocol-buffer'
            ? description.protocolBuffer
            : undefined
      // A core that keeps the stores takes this one's, whatever writes the component, and
      // says whether it will also write it. That it may only before anything is sent, as below.
      if (offered.store) {
        if (!native && !storeRefused && useNativeStore(offered, timestamps.size > 0 ? undefined : kind)) {
          core = offered
          if (onChangeCallbacks.size > 0) core.notify(componentId)
          // a core that receives stores what the engine sends itself, the value made by this
          core.receiving?.decoder(componentId, (bytes) => schema.deserialize(new ReadWriteByteBuffer(bytes)))
        }
        return !!core
      }
      // only before anything is sent: what was sent, and when, is not handed over
      if (core || !kind || timestamps.size > 0) return !!core
      if (offered.component(componentId, kind, data, dirtyIterator, resend)) {
        core = offered
        if (onChangeCallbacks.size > 0) core.notify(componentId)
      }
      return !!core
    },
    __nativeCore() {
      return core
    },
    __nativeCoreHoldsValues() {
      coreHoldsValues = !!core
    },
    __onChangeCallbacks(entity, value) {
      const cbs = onChangeCallbacks.get(entity)
      if (!cbs) return
      for (const cb of cbs) {
        cb(value)
      }
    }
  }
  return definition
}
