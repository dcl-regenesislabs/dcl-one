// Benchmark of the size check that splits CRDT messages into chunks: the check alone, one engine tick with a network
// transport, and `engineToCrdt`. It reads the built packages. Run in library/js-sdk-toolchain, after `make build`:
//   node_modules/.bin/tsx test/bench/crdt-chunk-size.bench.ts
import type { Entity, IEngine } from '../../packages/@dcl/ecs/dist'
import { Engine } from '../../packages/@dcl/ecs/dist'
import * as components from '../../packages/@dcl/ecs/dist/components'
import { ReadWriteByteBuffer } from '../../packages/@dcl/ecs/dist/serialization/ByteBuffer'
import { engineToCrdt } from '../../packages/@dcl/sdk/network/state'
import type { BenchCase } from './timing'
import { digest, measure, report } from './timing'

const SIZES = [512, 4096]
const LIMIT_BYTES = 12 * 1024
const MESSAGE = new Uint8Array(48).fill(7)

// The check alone, in its two forms. Both forms are in every build, so this pair compares the forms, not two builds.
function checkCase(form: 'toBinary().byteLength' | 'currentWriteOffset()', size: number): BenchCase<unknown> {
  const buffer = new ReadWriteByteBuffer()
  const read = form === 'currentWriteOffset()' ? () => buffer.currentWriteOffset() : () => buffer.toBinary().byteLength
  const run = () => {
    let chunks = 0
    buffer.resetBuffer()
    for (let index = 0; index < size; index++) {
      if (read() + MESSAGE.byteLength > LIMIT_BYTES) {
        chunks++
        buffer.resetBuffer()
      }
      buffer.writeBuffer(MESSAGE, false)
    }
    return chunks
  }
  return { name: `size check by ${form}, M=${size}`, setup: () => undefined, run, check: () => String(run()) }
}

function networkEngine(size: number) {
  const sent: Uint8Array[] = []
  const engine = Engine()
  const Transform = components.Transform(engine)
  const NetworkEntity = components.NetworkEntity(engine)
  const entities: Entity[] = []
  for (let index = 0; index < size; index++) {
    const entity = engine.addEntity()
    entities.push(entity)
    NetworkEntity.create(entity, { networkId: 1, entityId: entity })
    Transform.create(entity, { position: { x: index, y: 1, z: 2 } })
  }
  engine.addTransport({
    type: 'network',
    filter: () => true,
    send: async (message) => {
      sent.length = 0
      for (const chunk of Array.isArray(message) ? message : [message]) sent.push(chunk)
    }
  })
  const moveAll = (step: number) => {
    for (const entity of entities) Transform.getMutable(entity).position.x = entity + step
  }
  return { engine, moveAll, sent }
}

function digestChunks(chunks: Uint8Array[]): string {
  const bytes: number[] = []
  for (const chunk of chunks) bytes.push(chunk.byteLength, ...chunk)
  return `${chunks.length} chunks, ${digest(bytes)}`
}

// One tick: every entity has a changed Transform, and the network transport gets the messages in chunks.
async function tickCase(size: number): Promise<BenchCase<IEngine>> {
  const { engine, moveAll } = networkEngine(size)
  await engine.update(1)
  let step = 0
  const setup = () => {
    moveAll(++step)
    return engine
  }
  return {
    name: `engine tick with a network transport, M=${size}`,
    setup,
    run: (state) => state.update(1),
    check: async () => {
      const fresh = networkEngine(size)
      await fresh.engine.update(1)
      fresh.moveAll(1)
      await fresh.engine.update(1)
      return digestChunks(fresh.sent)
    }
  }
}

async function stateCase(size: number): Promise<BenchCase<IEngine>> {
  const { engine } = networkEngine(size)
  await engine.update(1)
  return {
    name: `engineToCrdt, M=${size}`,
    setup: () => engine,
    run: (state) => engineToCrdt(state),
    check: () => digestChunks(engineToCrdt(engine))
  }
}

async function main() {
  const results = []
  for (const size of SIZES) {
    results.push(await measure(checkCase('toBinary().byteLength', size)))
    results.push(await measure(checkCase('currentWriteOffset()', size)))
  }
  for (const size of SIZES) results.push(await measure(await tickCase(size)))
  for (const size of SIZES) results.push(await measure(await stateCase(size)))
  report(results)
}

void main()
