import type { Entity } from '../../packages/@dcl/ecs/src'
import { CrdtMessageType } from '../../packages/@dcl/ecs/src'
import type { ByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import { ReadWriteByteBuffer } from '../../packages/@dcl/ecs/src/serialization/ByteBuffer'
import { PutComponentOperation } from '../../packages/@dcl/ecs/src/serialization/crdt'
import { dataCompare } from '../../packages/@dcl/ecs/src/systems/crdt/utils'
import {
  createUpdateLwwFromCrdt,
  createDumpLwwFunctionFromCrdt
} from '../../packages/@dcl/ecs/src/engine/lww-element-set-component-definition'

describe('dataCompare', () => {
  const testCases = [
    [1, 1, 0],
    [1, 0, 1],
    [0, 1, -1],
    [Uint8Array.of(0, 0), Uint8Array.of(0), 1],
    [Uint8Array.of(0, 0), Uint8Array.of(0, 0), 0],
    [Uint8Array.of(0), Uint8Array.of(0, 0), -1],
    [Uint8Array.of(1), Uint8Array.of(0), 1],
    [Uint8Array.of(1), Uint8Array.of(1), 0],
    [Uint8Array.of(0), Uint8Array.of(1), -1],
    [null, 1, -1],
    [1, null, 1],
    ['a', null, 1],
    ['a', 'a', 0],
    ['a', 'b', -1],
    ['aa', 'b', 1],
    ['a', 'bb', -1]
  ] as const
  let i = 0
  for (const [a, b, result] of testCases) {
    it(`runs test case ${i++}`, () => {
      expect({ a, b, result: dataCompare(a, b) }).toEqual({ a, b, result: result })
    })
  }
})

describe('Conflict resolution rules for LWW-ElementSet based components', () => {
  const schema = {
    serialize(value: number, builder: ByteBuffer) {
      builder.writeInt8(value)
    },
    deserialize(reader: ByteBuffer) {
      return reader.readInt8()
    }
  }
  const componentId = 1
  const timestamps = new Map<Entity, number>()
  const data = new Map<Entity, number>()

  const lastSentData = new Map<Entity, Uint8Array>()
  const updateFn = createUpdateLwwFromCrdt(componentId, timestamps, schema, data, lastSentData)
  const dumpFn = createDumpLwwFunctionFromCrdt(componentId, timestamps, schema, data)

  it('PUT an unexistent value should succeed', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(1),
      entityId,
      timestamp: 0,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(1)

    // state assertions
    expect(data.get(entityId)).toEqual(1)
    expect(timestamps.get(entityId)).toEqual(0)
  })

  it('PUT the same value and timestamp should be idempotent', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(1),
      entityId,
      timestamp: 0,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(1)

    // state assertions
    expect(data.get(entityId)).toEqual(1)
    expect(timestamps.get(entityId)).toEqual(0)
  })

  it('PUT a newer (timestamp) value should accept it', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(1),
      entityId,
      timestamp: 1,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(1)

    // state assertions
    expect(data.get(entityId)).toEqual(1)
    expect(timestamps.get(entityId)).toEqual(1)
  })

  it('PUT an older (timestamp) value should reject the change and return a "correction" message', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(1),
      entityId,
      timestamp: 0,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toMatchObject({
      componentId,
      entityId,
      data: Uint8Array.of(1),
      timestamp: 1,
      type: CrdtMessageType.PUT_COMPONENT
    })
    expect(currentValue).toEqual(1)

    // state assertions
    expect(data.get(entityId)).toEqual(1)
    expect(timestamps.get(entityId)).toEqual(1)
  })

  it('PUT a conflicting timestamp with higher value should accept the higher value', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(2),
      entityId,
      timestamp: 1,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(2)

    // state assertions
    expect(data.get(entityId)).toEqual(2)
    expect(timestamps.get(entityId)).toEqual(1)
  })

  it('DELETE a conflicting timestamp should keep the value and return a correction message', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      timestamp: 1,
      type: CrdtMessageType.DELETE_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual({
      componentId,
      data: Uint8Array.of(2),
      entityId,
      timestamp: 1,
      type: CrdtMessageType.PUT_COMPONENT
    })
    expect(currentValue).toEqual(2)

    // state assertions
    expect(data.get(entityId)).toEqual(2)
    expect(timestamps.get(entityId)).toEqual(1)
  })

  it('DELETE with a new timestamp should succeed', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      timestamp: 3,
      type: CrdtMessageType.DELETE_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(undefined)

    // state assertions
    expect(data.get(entityId)).toEqual(undefined)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('DELETE is idempotent', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      timestamp: 3,
      type: CrdtMessageType.DELETE_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(undefined)

    // state assertions
    expect(data.get(entityId)).toEqual(undefined)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('PUT an old timestamp should return a DELETE correction message', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      data: Uint8Array.of(2),
      entityId,
      timestamp: 0,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual({
      componentId,
      entityId,
      timestamp: 3,
      type: CrdtMessageType.DELETE_COMPONENT
    })
    expect(currentValue).toEqual(undefined)

    // state assertions
    expect(data.get(entityId)).toEqual(undefined)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('PUT using the same timestamp as the delete should be accepted', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      data: Uint8Array.of(10),
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(10)

    // state assertions
    expect(data.get(entityId)).toEqual(10)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('PUT is idempotent', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      data: Uint8Array.of(10),
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual(null)
    expect(currentValue).toEqual(10)

    // state assertions
    expect(data.get(entityId)).toEqual(10)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('PUT in case of null data it keeps the current state and returns correction message', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      data: null as any,
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual({
      componentId,
      entityId,
      data: Uint8Array.of(10),
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })
    expect(currentValue).toEqual(10)

    // state assertions
    expect(data.get(entityId)).toEqual(10)
    expect(timestamps.get(entityId)).toEqual(3)
  })

  it('PUT in case of empty data returns a correction message', () => {
    const entityId = 0 as Entity

    const [conflict, currentValue] = updateFn({
      componentId,
      entityId,
      data: new Uint8Array(),
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })

    // result assertions
    expect(conflict).toEqual({
      componentId,
      entityId,
      data: Uint8Array.of(10),
      timestamp: 3,
      type: CrdtMessageType.PUT_COMPONENT
    })
    expect(currentValue).toEqual(10)

    // state assertions
    expect(data.get(entityId)).toEqual(10)
    expect(timestamps.get(entityId)).toEqual(3)
  })
  describe('when using the dump function', () => {
    it('should concat all the binary data in the byte buffer', () => {
      const buffer: ByteBuffer = new ReadWriteByteBuffer()
      expect(buffer.toBinary()).toHaveLength(0)
      dumpFn(buffer)
      expect(buffer.toBinary().length).toBeGreaterThan(0)
    })

    it('gives each entity its own payload for values of different sizes, a deleted value and a filter', () => {
      const strSchema = {
        serialize(value: string, builder: ByteBuffer) {
          builder.writeUtf8String(value)
        },
        deserialize(reader: ByteBuffer) {
          return reader.readUtf8String()
        }
      }
      const dumpTimestamps = new Map<Entity, number>()
      const dumpData = new Map<Entity, string>()

      const eLarge = 1 as Entity
      const eSmall = 2 as Entity
      const eDeleted = 3 as Entity
      const eFiltered = 4 as Entity
      const eMedium = 5 as Entity

      const largePayload = 'L'.repeat(15000)
      const smallPayload = 'ok'
      const mediumPayload = 'M'.repeat(256)

      dumpTimestamps.set(eLarge, 10)
      dumpData.set(eLarge, largePayload)
      dumpTimestamps.set(eSmall, 20)
      dumpData.set(eSmall, smallPayload)
      dumpTimestamps.set(eDeleted, 30)
      dumpTimestamps.set(eFiltered, 40)
      dumpData.set(eFiltered, 'filtered-out')
      dumpTimestamps.set(eMedium, 50)
      dumpData.set(eMedium, mediumPayload)

      const dumpStrings = createDumpLwwFunctionFromCrdt(99, dumpTimestamps, strSchema, dumpData)
      const out = new ReadWriteByteBuffer()
      dumpStrings(out, (ent) => ent !== eFiltered)

      const reader = new ReadWriteByteBuffer(out.toBinary())
      const messages: Array<{
        type: CrdtMessageType
        entityId: Entity
        componentId: number
        timestamp: number
        value?: string
      }> = []

      while (reader.remainingBytes() > 0) {
        const length = reader.readUint32()
        const type = reader.readUint32() as CrdtMessageType
        const entityId = reader.readUint32() as Entity
        const cid = reader.readUint32()
        const timestamp = reader.readUint32()
        if (type === CrdtMessageType.PUT_COMPONENT) {
          const payload = reader.readBuffer()
          const value = strSchema.deserialize(new ReadWriteByteBuffer(payload))
          expect(length).toBe(24 + payload.byteLength)
          messages.push({ type, entityId, componentId: cid, timestamp, value })
        } else {
          expect(length).toBe(20)
          messages.push({ type, entityId, componentId: cid, timestamp })
        }
      }

      expect(messages).toEqual([
        { type: CrdtMessageType.PUT_COMPONENT, entityId: eLarge, componentId: 99, timestamp: 10, value: largePayload },
        { type: CrdtMessageType.PUT_COMPONENT, entityId: eSmall, componentId: 99, timestamp: 20, value: smallPayload },
        { type: CrdtMessageType.DELETE_COMPONENT, entityId: eDeleted, componentId: 99, timestamp: 30 },
        { type: CrdtMessageType.PUT_COMPONENT, entityId: eMedium, componentId: 99, timestamp: 50, value: mediumPayload }
      ])
    })

    it('zeroes recycled scratch bytes so reserved padding matches fresh per-record buffers', () => {
      type PaddedRecord = {
        reservedLength: number
        writes: Array<[offset: number, byte: number]>
      }

      const paddedSchema = {
        serialize(value: PaddedRecord, builder: ByteBuffer) {
          const base = builder.incrementWriteOffset(value.reservedLength)
          for (const [offset, byte] of value.writes) {
            builder.setUint8(base + offset, byte)
          }
        },
        deserialize(reader: ByteBuffer) {
          const bytes = reader.toBinary()
          return {
            reservedLength: bytes.byteLength,
            writes: Array.from(bytes, (byte, offset) => [offset, byte] as [number, number])
          }
        }
      }

      const dumpTimestamps = new Map<Entity, number>()
      const dumpData = new Map<Entity, PaddedRecord>()

      const eFirst = 1 as Entity
      const eSecond = 2 as Entity
      const eThird = 3 as Entity

      // First record writes non-zero bytes including byte 1 = 91 and higher offsets.
      dumpTimestamps.set(eFirst, 1)
      dumpData.set(eFirst, {
        reservedLength: 4,
        writes: [
          [0, 10],
          [1, 91],
          [2, 92],
          [3, 93]
        ]
      })

      // Second record reserves 2 bytes and leaves padding byte 1 untouched: must be [11, 0], never [11, 91].
      dumpTimestamps.set(eSecond, 2)
      dumpData.set(eSecond, {
        reservedLength: 2,
        writes: [[0, 11]]
      })

      // Third record grows beyond the second record's length and leaves interior padding bytes untouched,
      // verifying bytes 2..3 from the first record were also cleared.
      dumpTimestamps.set(eThird, 3)
      dumpData.set(eThird, {
        reservedLength: 6,
        writes: [
          [0, 22],
          [5, 33]
        ]
      })

      const dumpPadded = createDumpLwwFunctionFromCrdt(123, dumpTimestamps, paddedSchema, dumpData)
      const actualOut = new ReadWriteByteBuffer()
      dumpPadded(actualOut)

      // Build exact reference output using a fresh ByteBuffer per record.
      const referenceOut = new ReadWriteByteBuffer()
      for (const [entity, timestamp] of dumpTimestamps) {
        const fresh = new ReadWriteByteBuffer()
        paddedSchema.serialize(dumpData.get(entity)!, fresh)
        PutComponentOperation.write(entity, timestamp, 123, fresh.toBinary(), referenceOut)
      }

      expect(actualOut.toBinary()).toEqual(referenceOut.toBinary())

      const reader = new ReadWriteByteBuffer(actualOut.toCopiedBinary())
      const payloads: number[][] = []
      while (reader.remainingBytes() > 0) {
        reader.readUint32() // length
        const type = reader.readUint32() as CrdtMessageType
        reader.readUint32() // entityId
        reader.readUint32() // componentId
        reader.readUint32() // timestamp
        expect(type).toBe(CrdtMessageType.PUT_COMPONENT)
        payloads.push(Array.from(reader.readBuffer()))
      }

      expect(payloads).toEqual([
        [10, 91, 92, 93],
        [11, 0],
        [22, 0, 0, 0, 0, 33]
      ])
    })

    it('clears bytes written past the final write offset and drops oversized scratch buffers', () => {
      type CustomRecord =
        | { kind: 'write-beyond-offset' }
        | { kind: 'advance-and-rewind' }
        | { kind: 'advance-and-reset' }
        | { kind: 'oversized'; size: number }
        | { kind: 'padded'; reservedLength: number; firstByte: number }

      const observedCapacities: number[] = []
      const customSchema = {
        serialize(value: CustomRecord, builder: ByteBuffer) {
          observedCapacities.push(builder.bufferLength())
          switch (value.kind) {
            case 'write-beyond-offset': {
              // Final write offset is 1, while bytes 1 and 2 are dirtied past currentWriteOffset().
              builder.writeUint8(10)
              builder.setUint8(1, 91)
              builder.buffer()[2] = 92
              break
            }
            case 'advance-and-rewind': {
              // Advance write offset to 3 with non-zero bytes, then rewind back to 1.
              builder.writeUint8(12)
              builder.writeUint8(91)
              builder.writeUint8(93)
              builder.incrementWriteOffset(-2)
              break
            }
            case 'advance-and-reset': {
              // Advance write offset, reset buffer to 0, then write a shorter 1-byte payload.
              builder.writeUint8(13)
              builder.writeUint8(91)
              builder.writeUint8(94)
              builder.resetBuffer()
              builder.writeUint8(14)
              break
            }
            case 'oversized': {
              // Grow the scratch buffer past the 16 KiB retention ceiling.
              const bytes = new Uint8Array(value.size)
              bytes.fill(0x7f)
              builder.writeBuffer(bytes, false)
              break
            }
            case 'padded': {
              const base = builder.incrementWriteOffset(value.reservedLength)
              builder.setUint8(base, value.firstByte)
              break
            }
          }
        },
        deserialize(reader: ByteBuffer): CustomRecord {
          const bytes = reader.toBinary()
          return { kind: 'padded', reservedLength: bytes.byteLength, firstByte: bytes[0] ?? 0 }
        }
      }

      const dumpTimestamps = new Map<Entity, number>([
        [1 as Entity, 1],
        [2 as Entity, 2],
        [3 as Entity, 3],
        [4 as Entity, 4],
        [5 as Entity, 5],
        [6 as Entity, 6],
        [7 as Entity, 7],
        [8 as Entity, 8]
      ])
      const dumpData = new Map<Entity, CustomRecord>([
        [1 as Entity, { kind: 'write-beyond-offset' }],
        [2 as Entity, { kind: 'padded', reservedLength: 3, firstByte: 11 }],
        [3 as Entity, { kind: 'advance-and-rewind' }],
        [4 as Entity, { kind: 'padded', reservedLength: 3, firstByte: 21 }],
        [5 as Entity, { kind: 'advance-and-reset' }],
        [6 as Entity, { kind: 'padded', reservedLength: 3, firstByte: 31 }],
        [7 as Entity, { kind: 'oversized', size: 20000 }],
        [8 as Entity, { kind: 'padded', reservedLength: 2, firstByte: 41 }]
      ])

      const dumpCustom = createDumpLwwFunctionFromCrdt(124, dumpTimestamps, customSchema, dumpData)
      const actualOut = new ReadWriteByteBuffer()
      dumpCustom(actualOut)

      // Oversized entity 7 grew the scratch buffer past 16 KiB; entity 8 must get a fresh default-sized buffer.
      const defaultCapacity = new ReadWriteByteBuffer().bufferLength()
      expect(observedCapacities[6]).toBe(defaultCapacity)
      expect(observedCapacities[7]).toBe(defaultCapacity)

      // Build exact reference output using a fresh ByteBuffer per record.
      const referenceOut = new ReadWriteByteBuffer()
      for (const [entity, timestamp] of dumpTimestamps) {
        const fresh = new ReadWriteByteBuffer()
        customSchema.serialize(dumpData.get(entity)!, fresh)
        PutComponentOperation.write(entity, timestamp, 124, fresh.toBinary(), referenceOut)
      }

      expect(actualOut.toBinary()).toEqual(referenceOut.toBinary())

      const reader = new ReadWriteByteBuffer(actualOut.toCopiedBinary())
      const payloads: Uint8Array[] = []
      while (reader.remainingBytes() > 0) {
        reader.readUint32() // length
        const type = reader.readUint32() as CrdtMessageType
        reader.readUint32() // entityId
        reader.readUint32() // componentId
        reader.readUint32() // timestamp
        expect(type).toBe(CrdtMessageType.PUT_COMPONENT)
        payloads.push(new Uint8Array(reader.readBuffer()))
      }

      expect(Array.from(payloads[0])).toEqual([10])
      expect(Array.from(payloads[1])).toEqual([11, 0, 0])
      expect(Array.from(payloads[2])).toEqual([12])
      expect(Array.from(payloads[3])).toEqual([21, 0, 0])
      expect(Array.from(payloads[4])).toEqual([14])
      expect(Array.from(payloads[5])).toEqual([31, 0, 0])
      expect(payloads[6].byteLength).toBe(20000)
      expect(Array.from(payloads[7])).toEqual([41, 0])
    })
  })
})
