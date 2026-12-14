import type { Entity } from '../../packages/@dcl/ecs/src'
import {
  components,
  Engine,
  getComponentEntityTree,
  removeEntityWithChildren,
  Schemas
} from '../../packages/@dcl/ecs/src'

describe('getComponentEntityTree', () => {
  it('yields descendants in postorder while preserving sibling component iteration order', () => {
    const engine = Engine()
    const Tree = engine.defineComponent('test::TreeOrder', { parent: Schemas.Entity })

    const root = engine.addEntity()
    const childA = engine.addEntity()
    const childB = engine.addEntity()
    const grandA1 = engine.addEntity()
    const grandA2 = engine.addEntity()
    const grandB1 = engine.addEntity()
    const unrelated = engine.addEntity()

    Tree.create(root)
    Tree.create(childA, { parent: root })
    Tree.create(childB, { parent: root })
    Tree.create(grandA1, { parent: childA })
    Tree.create(grandA2, { parent: childA })
    Tree.create(grandB1, { parent: childB })
    Tree.create(unrelated)

    expect(Array.from(getComponentEntityTree(engine, root, Tree))).toEqual([
      grandA1,
      grandA2,
      childA,
      grandB1,
      childB,
      root
    ])
  })

  it('returns empty when the root entity does not have the component', () => {
    const engine = Engine()
    const Tree = engine.defineComponent('test::TreeMissingRoot', { parent: Schemas.Entity })

    const missingRoot = engine.addEntity()
    const child = engine.addEntity()
    Tree.create(child, { parent: missingRoot })

    expect(Array.from(getComponentEntityTree(engine, missingRoot, Tree))).toEqual([])
  })

  it('handles RootEntity (entity 0) as a valid parent', () => {
    const engine = Engine()
    const Transform = components.Transform(engine)

    Transform.create(engine.RootEntity)
    const child = engine.addEntity()
    const grandChild = engine.addEntity()
    Transform.create(child, { parent: engine.RootEntity })
    Transform.create(grandChild, { parent: child })

    expect(Array.from(getComponentEntityTree(engine, engine.RootEntity, Transform))).toEqual([
      grandChild,
      child,
      engine.RootEntity
    ])
  })

  it('terminates on self-cycles and multi-node cycles in exact postorder', () => {
    const engine = Engine()
    const Tree = engine.defineComponent('test::TreeCycles', { parent: Schemas.Entity })

    const selfNode = engine.addEntity()
    Tree.create(selfNode, { parent: selfNode })
    expect(Array.from(getComponentEntityTree(engine, selfNode, Tree))).toEqual([selfNode])

    const a = engine.addEntity()
    const b = engine.addEntity()
    const c = engine.addEntity()
    const branch = engine.addEntity()
    Tree.create(a, { parent: c })
    Tree.create(b, { parent: a })
    Tree.create(c, { parent: b })
    Tree.create(branch, { parent: b })

    expect(Array.from(getComponentEntityTree(engine, a, Tree))).toEqual([c, branch, b, a])
  })

  it('handles deep linear chains and wide fan-out trees without stack overflow', () => {
    const engine = Engine()
    const Tree = engine.defineComponent('test::TreeScale', { parent: Schemas.Entity })

    // Deep chain of 5000 entities
    const deep: Entity[] = []
    for (let i = 0; i < 5000; i++) {
      const entity = engine.addEntity()
      Tree.create(entity, i === 0 ? {} : { parent: deep[i - 1] })
      deep.push(entity)
    }

    const deepResult = Array.from(getComponentEntityTree(engine, deep[0], Tree))
    expect(deepResult).toHaveLength(5000)
    expect(deepResult[0]).toBe(deep[4999])
    expect(deepResult[4999]).toBe(deep[0])

    // Wide tree of 2000 direct children
    const wideRoot = engine.addEntity()
    Tree.create(wideRoot)
    const wideChildren: Entity[] = []
    for (let i = 0; i < 2000; i++) {
      const child = engine.addEntity()
      Tree.create(child, { parent: wideRoot })
      wideChildren.push(child)
    }

    const wideResult = Array.from(getComponentEntityTree(engine, wideRoot, Tree))
    expect(wideResult).toEqual([...wideChildren, wideRoot])
  })

  it('reads the hierarchy at the call: later changes do not change the entities of the iteration', () => {
    const engine = Engine()
    const Transform = components.Transform(engine)

    const root = engine.addEntity()
    const childA = engine.addEntity()
    const grandChild = engine.addEntity()
    const childB = engine.addEntity()
    Transform.create(root)
    Transform.create(childA, { parent: root })
    Transform.create(grandChild, { parent: childA })
    Transform.create(childB, { parent: root })

    const tree = getComponentEntityTree(engine, root, Transform)

    // A change between the call and the first step is not in the iteration.
    const late = engine.addEntity()
    Transform.create(late, { parent: root })
    Transform.deleteFrom(grandChild)

    const visited: Entity[] = []
    for (const ent of tree) {
      visited.push(ent)
      // A removal of an entity that the iteration has not reached is not in the iteration either.
      if (ent === grandChild) engine.removeEntity(childB)
    }

    expect(visited).toEqual([grandChild, childA, childB, root])
  })
})

describe('removeEntityWithChildren for network-parented hierarchies', () => {
  it('removes multi-level network hierarchies in preorder and isolates distinct (networkId, entityId) pairs', () => {
    const engine = Engine()
    const Transform = components.Transform(engine)
    const NetworkEntity = components.NetworkEntity(engine)
    const NetworkParent = components.NetworkParent(engine)

    const root = engine.addEntity()
    const childA = engine.addEntity()
    const childB = engine.addEntity()
    const grandA1 = engine.addEntity()
    const otherNetSameEntityId = engine.addEntity()
    const otherNetChild = engine.addEntity()

    for (const e of [root, childA, childB, grandA1, otherNetSameEntityId, otherNetChild]) {
      Transform.create(e)
    }

    // Both roots share network entityId 512, distinguished only by networkId.
    NetworkEntity.create(root, { networkId: 1, entityId: 512 as Entity })
    NetworkEntity.create(childA, { networkId: 1, entityId: 513 as Entity })
    NetworkEntity.create(childB, { networkId: 1, entityId: 514 as Entity })
    NetworkEntity.create(grandA1, { networkId: 1, entityId: 515 as Entity })

    NetworkParent.create(childA, { networkId: 1, entityId: 512 as Entity })
    NetworkParent.create(childB, { networkId: 1, entityId: 512 as Entity })
    NetworkParent.create(grandA1, { networkId: 1, entityId: 513 as Entity })

    NetworkEntity.create(otherNetSameEntityId, { networkId: 2, entityId: 512 as Entity })
    NetworkEntity.create(otherNetChild, { networkId: 2, entityId: 513 as Entity })
    NetworkParent.create(otherNetChild, { networkId: 2, entityId: 512 as Entity })

    const removedOrder: Entity[] = []
    const origRemove = engine.removeEntity.bind(engine)
    const trackingEngine = {
      getEntitiesWith: engine.getEntitiesWith.bind(engine),
      defineComponentFromSchema: engine.defineComponentFromSchema.bind(engine),
      defineComponent: engine.defineComponent.bind(engine),
      removeEntity(ent: Entity) {
        removedOrder.push(ent)
        return origRemove(ent)
      }
    }

    removeEntityWithChildren(trackingEngine, root)

    expect(removedOrder).toEqual([root, childA, grandA1, childB])
    expect(Transform.has(root)).toBe(false)
    expect(Transform.has(childA)).toBe(false)
    expect(Transform.has(childB)).toBe(false)
    expect(Transform.has(grandA1)).toBe(false)

    // The other network's tree with the same numeric entityId must remain untouched.
    expect(Transform.has(otherNetSameEntityId)).toBe(true)
    expect(Transform.has(otherNetChild)).toBe(true)
  })

  // The engine of these tests records each removal and stops a walk that does not end.
  function recordingEngine(engine: ReturnType<typeof Engine>, removedOrder: Entity[]) {
    return {
      getEntitiesWith: engine.getEntitiesWith.bind(engine),
      defineComponentFromSchema: engine.defineComponentFromSchema.bind(engine),
      defineComponent: engine.defineComponent.bind(engine),
      removeEntity(ent: Entity) {
        if (removedOrder.length >= 16) throw new Error('the removal does not end')
        removedOrder.push(ent)
        return engine.removeEntity(ent)
      }
    }
  }

  it('removes each entity of a NetworkParent cycle one time, a parent before its children', () => {
    const engine = Engine()
    const Transform = components.Transform(engine)
    const NetworkEntity = components.NetworkEntity(engine)
    const NetworkParent = components.NetworkParent(engine)

    const a = engine.addEntity()
    const b = engine.addEntity()
    const c = engine.addEntity()
    const d = engine.addEntity()
    for (const e of [a, b, c, d]) Transform.create(e)

    NetworkEntity.create(a, { networkId: 7, entityId: 100 as Entity })
    NetworkEntity.create(b, { networkId: 7, entityId: 101 as Entity })
    NetworkEntity.create(c, { networkId: 7, entityId: 102 as Entity })
    NetworkEntity.create(d, { networkId: 7, entityId: 103 as Entity })
    // The cycle is a > b > c > a; d is a second child of a.
    NetworkParent.create(a, { networkId: 7, entityId: 102 as Entity })
    NetworkParent.create(b, { networkId: 7, entityId: 100 as Entity })
    NetworkParent.create(c, { networkId: 7, entityId: 101 as Entity })
    NetworkParent.create(d, { networkId: 7, entityId: 100 as Entity })

    const removedOrder: Entity[] = []
    removeEntityWithChildren(recordingEngine(engine, removedOrder), a)

    expect(removedOrder).toEqual([a, b, c, d])
    for (const e of [a, b, c, d]) expect(Transform.has(e)).toBe(false)
  })

  it('ends on a NetworkParent cycle of entities that keep their components', () => {
    const engine = Engine()
    const NetworkEntity = components.NetworkEntity(engine)
    const NetworkParent = components.NetworkParent(engine)

    // The engine keeps the components of an entity in the range reserved for avatars, so the removal of one of them
    // does not open the cycle.
    const own = 40 as Entity
    const first = 41 as Entity
    const second = 42 as Entity
    NetworkEntity.create(own, { networkId: 7, entityId: 200 as Entity })
    NetworkParent.create(own, { networkId: 7, entityId: 200 as Entity })
    NetworkEntity.create(first, { networkId: 7, entityId: 201 as Entity })
    NetworkEntity.create(second, { networkId: 7, entityId: 202 as Entity })
    NetworkParent.create(first, { networkId: 7, entityId: 202 as Entity })
    NetworkParent.create(second, { networkId: 7, entityId: 201 as Entity })

    const ownOrder: Entity[] = []
    removeEntityWithChildren(recordingEngine(engine, ownOrder), own)
    expect(ownOrder).toEqual([own])

    const pairOrder: Entity[] = []
    removeEntityWithChildren(recordingEngine(engine, pairOrder), first)
    expect(pairOrder).toEqual([first, second])
    expect(NetworkParent.has(first)).toBe(true)
  })
})
