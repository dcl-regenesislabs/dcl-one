// Benchmark of `dumpCrdtStateToBuffer` on last-write-wins components: a schema from `Schemas`, a custom schema that
// reserves bytes, and the time in garbage collection over a burst of dumps. It reads the built package.
// Run in library/js-sdk-toolchain, after `make build`:
//   node_modules/.bin/tsx test/bench/lww-dump.bench.ts
import { PerformanceObserver } from 'perf_hooks'
import type { Entity, ISchema } from '../../packages/@dcl/ecs/dist'
import { Engine, Schemas } from '../../packages/@dcl/ecs/dist'
import type { ByteBuffer } from '../../packages/@dcl/ecs/dist/serialization/ByteBuffer'
import { ReadWriteByteBuffer } from '../../packages/@dcl/ecs/dist/serialization/ByteBuffer'
import type { BenchCase, BenchResult } from './timing'
import { digest, measure, report, summarize } from './timing'

const SIZES = [500, 5000]
const BURST_SIZE = 5000
const BURST_DUMPS = 40
const BURST_ROUNDS = 10

type Dump = (buffer: ByteBuffer) => void

// A component is in the dump only after a tick has given its values a timestamp.
async function standardComponent(size: number): Promise<Dump> {
  const engine = Engine()
  const Standard = engine.defineComponent('bench::Standard', {
    id: Schemas.Int,
    label: Schemas.String,
    position: Schemas.Vector3,
    visible: Schemas.Boolean
  })
  for (let index = 0; index < size; index++) {
    Standard.create(engine.addEntity(), {
      id: index,
      label: `entity-${index}`,
      position: { x: index, y: 2, z: 3 },
      visible: index % 2 === 0
    })
  }
  await engine.update(1)
  return (buffer) => Standard.dumpCrdtStateToBuffer(buffer)
}

// Reserves `length` bytes and writes only the first and the last of them: the bytes between must read as zero.
const paddedSchema: ISchema<{ length: number; mark: number }> = {
  serialize(value, builder) {
    const base = builder.incrementWriteOffset(value.length)
    builder.setUint8(base, value.mark)
    builder.setUint8(base + value.length - 1, value.mark)
  },
  deserialize(reader) {
    const bytes = reader.toBinary()
    return { length: bytes.byteLength, mark: bytes[0] }
  },
  create: () => ({ length: 2, mark: 0 }),
  jsonSchema: { type: 'object', properties: {}, serializationType: 'unknown' }
}

async function paddedComponent(size: number): Promise<Dump> {
  const engine = Engine()
  const Padded = engine.defineComponentFromSchema('bench::Padded', paddedSchema)
  for (let index = 0; index < size; index++) {
    Padded.create(engine.addEntity() as Entity, { length: 2 + (index % 31), mark: 1 + (index % 200) })
  }
  await engine.update(1)
  return (buffer) => Padded.dumpCrdtStateToBuffer(buffer)
}

function dumpCase(kind: string, dump: Dump, size: number): BenchCase<unknown> {
  const run = () => {
    const buffer = new ReadWriteByteBuffer()
    dump(buffer)
    return buffer
  }
  return { name: `dump, ${kind}, N=${size}`, setup: () => undefined, run, check: () => digest(run().toBinary()) }
}

// The pauses of the garbage collector during a burst of dumps, as the collector reports them.
async function collectorCase(dump: Dump): Promise<BenchResult> {
  let pausedMs = 0
  const observer = new PerformanceObserver((list) => {
    for (const entry of list.getEntries()) pausedMs += entry.duration
  })
  observer.observe({ entryTypes: ['gc'] })
  // The observer gets its entries on a later turn of the event loop.
  const flush = () => new Promise((resolve) => setTimeout(resolve, 20))
  const pausesUs: number[] = []
  for (let round = -1; round < BURST_ROUNDS; round++) {
    await flush()
    pausedMs = 0
    for (let index = 0; index < BURST_DUMPS; index++) dump(new ReadWriteByteBuffer())
    await flush()
    if (round >= 0) pausesUs.push(pausedMs * 1000)
  }
  observer.disconnect()
  return summarize(`time in garbage collection, ${BURST_DUMPS} dumps, standard schema, N=${BURST_SIZE}`, pausesUs)
}

async function main() {
  const results = []
  for (const size of SIZES)
    results.push(await measure(dumpCase('standard schema', await standardComponent(size), size)))
  for (const size of SIZES)
    results.push(await measure(dumpCase('custom schema with reserved bytes', await paddedComponent(size), size)))
  results.push(await collectorCase(await standardComponent(BURST_SIZE)))
  report(results)
}

void main()
