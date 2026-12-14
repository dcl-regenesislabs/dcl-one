// Benchmark of `getComponentEntityTree` and of `removeEntityWithChildren` on a network entity.
// It reads the built package. Run in library/js-sdk-toolchain, after `make build`:
//   node_modules/.bin/tsx test/bench/entity-tree.bench.ts
import type { Entity, IEngine } from '../../packages/@dcl/ecs/dist'
import { Engine, getComponentEntityTree, removeEntityWithChildren } from '../../packages/@dcl/ecs/dist'
import * as components from '../../packages/@dcl/ecs/dist/components'
import type { BenchCase } from './timing'
import { digest, measure, report } from './timing'

type Shape = 'balanced' | 'chain'
const SIZES = [150, 2500]

const parentIndex = (shape: Shape, index: number) => (shape === 'balanced' ? (index - 1) >> 1 : index - 1)

function transformTree(shape: Shape, size: number) {
  const engine = Engine()
  const Transform = components.Transform(engine)
  const entities: Entity[] = []
  for (let index = 0; index < size; index++) {
    const entity = engine.addEntity()
    entities.push(entity)
    Transform.create(entity, index === 0 ? {} : { parent: entities[parentIndex(shape, index)] })
  }
  return { engine, Transform, root: entities[0] }
}

function networkTree(size: number): { engine: IEngine; root: Entity } {
  const engine = Engine()
  const NetworkEntity = components.NetworkEntity(engine)
  const NetworkParent = components.NetworkParent(engine)
  const entities: Entity[] = []
  for (let index = 0; index < size; index++) {
    const entity = engine.addEntity()
    entities.push(entity)
    NetworkEntity.create(entity, { networkId: 1, entityId: entity })
    if (index > 0) NetworkParent.create(entity, { networkId: 1, entityId: entities[parentIndex('balanced', index)] })
  }
  return { engine, root: entities[0] }
}

function treeCase(shape: Shape, size: number): BenchCase<unknown> {
  const { engine, Transform, root } = transformTree(shape, size)
  const walk = () => Array.from(getComponentEntityTree(engine, root, Transform))
  return {
    name: `getComponentEntityTree, ${shape}, N=${size}`,
    setup: () => undefined,
    run: walk,
    check: () => digest(walk())
  }
}

function removeCase(size: number): BenchCase<{ engine: IEngine; root: Entity }> {
  return {
    name: `removeEntityWithChildren, network entities, N=${size}`,
    setup: () => networkTree(size),
    run: ({ engine, root }) => removeEntityWithChildren(engine, root),
    check: () => {
      const { engine, root } = networkTree(size)
      const removed: Entity[] = []
      const remove = engine.removeEntity.bind(engine)
      const tracking = {
        getEntitiesWith: engine.getEntitiesWith.bind(engine),
        defineComponentFromSchema: engine.defineComponentFromSchema.bind(engine),
        defineComponent: engine.defineComponent.bind(engine),
        removeEntity(entity: Entity) {
          removed.push(entity)
          return remove(entity)
        }
      }
      removeEntityWithChildren(tracking, root)
      return digest(removed)
    }
  }
}

async function main() {
  const results = []
  for (const size of SIZES) results.push(await measure(treeCase('balanced', size)))
  for (const size of SIZES) results.push(await measure(treeCase('chain', size)))
  for (const size of SIZES) results.push(await measure(removeCase(size)))
  report(results)
}

void main()
