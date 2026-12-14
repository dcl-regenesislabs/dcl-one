import * as components from '../components'
import { componentNumberFromName } from '../components/component-number'
import { checkNotThenable } from '../runtime/invariant'
import { Schemas } from '../schemas'
import type { ISchema } from '../schemas/ISchema'
import type { MapResult, Spec } from '../schemas/Map'
import { ByteBuffer } from '../serialization/ByteBuffer'
import { crdtSceneSystem, OnChangeFunction } from '../systems/crdt'
import type { BuiltWith, NativeCore, Transport } from '../systems/crdt/types'
import type { ComponentDefinition } from './component'
import { createComponentDefinitionFromSchema } from './lww-element-set-component-definition'
import { Entity, EntityState, EntityUtils, MAX_U16, createEntityContainer } from './entity'
import type { ReadonlyComponentSchema } from './readonly'
import type { SystemFn } from './systems'
import { SystemItem, SystemContainer, SYSTEMS_REGULAR_PRIORITY } from './systems'
import type {
  IEngine,
  IEngineOptions,
  LastWriteWinElementSetComponentDefinition,
  MapComponentDefinition,
  PreEngine
} from './types'
import type { ValueSetOptions } from './grow-only-value-set-component-definition'
import { createValueSetComponentDefinitionFromSchema } from './grow-only-value-set-component-definition'
import { removeEntityWithChildren as removeEntityWithChildrenEngine } from '../runtime/helpers/tree'
import { CrdtMessageType } from '../serialization/crdt'
export * from './input'
export * from './readonly'
export * from './types'
export { Entity, ByteBuffer, SystemItem, OnChangeFunction }

/** RootEntity 0, PlayerEntity 1, CameraEntity 2 — see the engineInstance fields below. */
const NAMED_STATIC_ENTITIES = 3

function preEngine(options?: IEngineOptions, builtWith?: BuiltWith): PreEngine {
  const entityContainer = options?.entityContainer ?? createEntityContainer()
  const componentsDefinition = new Map<number, ComponentDefinition<unknown>>()
  const systems = SystemContainer()

  let sealed = false
  let nativeCore: NativeCore | undefined
  // another number whenever a component is defined or taken away (`componentsVersion`)
  let componentsChanges = 0

  function useNativeCore(core: NativeCore) {
    nativeCore = core
    for (const component of componentsDefinition.values()) {
      component.__useNativeCore?.(core)
    }
  }

  function addSystem(fn: SystemFn, priority: number = SYSTEMS_REGULAR_PRIORITY, name?: string) {
    systems.add(fn, priority, name)
  }

  function removeSystem(selector: string | SystemFn) {
    return systems.remove(selector)
  }

  function addEntity() {
    const entity = entityContainer.generateEntity()
    return entity
  }
  function removeEntity(entity: Entity) {
    // The renderer streams the avatar range and drops the scene's deletes there, so purging
    // locally is permanent: a one-shot component like PlayerIdentityData is never re-sent, and
    // the entity is left as a moving Transform with no identity. The three named static
    // entities are reserved too, but the renderer DOES apply scene deletes on them — that is
    // how InputModifier.deleteFrom(engine.PlayerEntity) clears an input lock — so they must
    // still be purged. Asking the container keeps this in step with whether it releases the
    // id, including for a custom container with a different reserved range.
    const [entityNumber] = EntityUtils.fromEntityId(entity)
    const isAvatarEntity =
      entityNumber >= NAMED_STATIC_ENTITIES && entityContainer.getEntityState(entity) === EntityState.Reserved

    const released = entityContainer.removeEntity(entity)
    nativeCore?.receiving?.removed(entity)
    if (isAvatarEntity) return released
    // An entity that was not in use is removed at once, and every earlier version of it with
    // it. Those are not told: a native core that is told of removals is told there were some.
    if (nativeCore?.input && entity > MAX_U16 && entityContainer.getEntityState(entity) === EntityState.Removed) {
      nativeCore.input.deleted()
    }

    for (const [, component] of componentsDefinition) {
      // TODO: hack for the moment.
      // We still need the NetworkEntity to forward this message to the SyncTransport.
      // If we remove it then we can't notify the other users which entity was deleted.
      if (component.componentName === 'core-schema::Network-Entity') continue
      component.entityDeleted(entity, true)
    }

    return released
  }

  function removeEntityWithChildren(entity: Entity) {
    return removeEntityWithChildrenEngine(
      { removeEntity, defineComponentFromSchema, getEntitiesWith, defineComponent },
      entity
    )
  }

  function registerComponentDefinition(
    componentName: string,
    component: ComponentDefinition<any>
  ): ComponentDefinition<any> {
    /* istanbul ignore next */
    if (sealed) throw new Error('Engine is already sealed. No components can be added at this stage')
    const componentId = componentNumberFromName(componentName)
    const prev = componentsDefinition.get(componentId)
    if (prev) {
      throw new Error(`Component number ${componentId} was already registered.`)
    }
    /* istanbul ignore next */
    if (component.componentName !== componentName) {
      throw new Error(
        `Component name doesn't match componentDefinition.componentName ${componentName} != ${component.componentName}`
      )
    }
    /* istanbul ignore next */
    if (component.componentId !== componentId) {
      throw new Error(
        `Component number doesn't match componentDefinition.componentId ${componentId} != ${component.componentId}`
      )
    }
    componentsDefinition.set(componentId, component)
    componentsChanges += 1
    return component
  }

  function defineComponentFromSchema<T>(componentName: string, schema: ISchema<T>) {
    const componentId = componentNumberFromName(componentName)
    const prev = componentsDefinition.get(componentId)
    if (prev) {
      // TODO: assert spec === prev.spec
      return prev as components.LastWriteWinElementSetComponentDefinition<T>
    }
    /* istanbul ignore next */
    if (sealed) throw new Error('Engine is already sealed. No components can be added at this stage')
    const newComponent: LastWriteWinElementSetComponentDefinition<T> = createComponentDefinitionFromSchema<T>(
      componentName,
      componentId,
      schema,
      builtWith
    )
    componentsDefinition.set(componentId, newComponent)
    componentsChanges += 1
    if (nativeCore) newComponent.__useNativeCore?.(nativeCore)
    return newComponent as components.LastWriteWinElementSetComponentDefinition<T>
  }

  function defineValueSetComponentFromSchema<T>(
    componentName: string,
    schema: ISchema<T>,
    options: ValueSetOptions<T>
  ): components.GrowOnlyValueSetComponentDefinition<T> {
    const componentId = componentNumberFromName(componentName)
    const prev = componentsDefinition.get(componentId)
    if (prev) {
      // TODO: assert spec === prev.spec
      return prev as components.GrowOnlyValueSetComponentDefinition<T>
    }
    /* istanbul ignore next */
    if (sealed) throw new Error('Engine is already sealed. No components can be added at this stage')
    const newComponent = createValueSetComponentDefinitionFromSchema<T>(componentName, componentId, schema, options)
    componentsDefinition.set(componentId, newComponent)
    componentsChanges += 1
    if (nativeCore) newComponent.__useNativeCore?.(nativeCore)
    return newComponent as components.GrowOnlyValueSetComponentDefinition<T>
  }

  function defineComponent<T extends Spec>(
    componentName: string,
    mapSpec: T,
    constructorDefault?: Partial<MapResult<T>>
  ) {
    const componentId = componentNumberFromName(componentName)
    const prev = componentsDefinition.get(componentId)
    if (prev) {
      // TODO: assert spec === prev.spec
      return prev as MapComponentDefinition<MapResult<T>>
    }
    if (sealed) throw new Error('Engine is already sealed. No components can be added at this stage')

    const schemaSpec = Schemas.Map(mapSpec, constructorDefault)
    const def = createComponentDefinitionFromSchema<MapResult<T>>(componentName, componentId, schemaSpec, builtWith)
    const newComponent: MapComponentDefinition<MapResult<T>> = {
      ...def,
      create(entity: Entity, val?: Partial<MapResult<T>>) {
        return def.create(entity, val as any)
      },
      createOrReplace(entity: Entity, val?: Partial<MapResult<T>>) {
        return def.createOrReplace(entity, val as any)
      }
    }

    componentsDefinition.set(componentId, newComponent)
    componentsChanges += 1
    // (a core that keeps the stores takes every component's: one that only writes them has
    // no use for a component of a scene's own, and declines it whenever it is offered)
    if (nativeCore?.store) newComponent.__useNativeCore?.(nativeCore)
    return newComponent
  }

  function getComponent<T>(componentIdOrName: number | string): ComponentDefinition<T> {
    const componentId =
      typeof componentIdOrName === 'number' ? componentIdOrName : componentNumberFromName(componentIdOrName)
    const component = componentsDefinition.get(componentId)
    if (!component) {
      throw new Error(
        `Component ${componentIdOrName} not found. You need to declare the components at the beginnig of the engine declaration`
      )
    }
    return component as ComponentDefinition<T>
  }

  function getComponentOrNull<T>(componentIdOrName: number | string): ComponentDefinition<T> | null {
    const componentId =
      typeof componentIdOrName === 'number' ? componentIdOrName : componentNumberFromName(componentIdOrName)
    return (
      (componentsDefinition.get(componentId) as ComponentDefinition<T>) ??
      /* istanbul ignore next */
      null
    )
  }

  function* iterateEntitiesWith<T extends [ComponentDefinition<any>, ...ComponentDefinition<any>[]]>(
    ...components: T
  ): Iterable<[Entity, ...ReadonlyComponentSchema<T>]> {
    for (const [entity, ...groupComp] of getComponentDefGroup(...components)) {
      yield [entity, ...groupComp.map((c) => c.get(entity))] as [Entity, ...ReadonlyComponentSchema<T>]
    }
  }

  function getEntitiesWith<T extends [ComponentDefinition<any>, ...ComponentDefinition<any>[]]>(
    ...components: T
  ): Iterable<[Entity, ...ReadonlyComponentSchema<T>]> {
    // A native core that keeps the components' stores goes through them itself, when every
    // component here is one it keeps: the same entities in the same order, each with what its
    // components' `get` answers. Otherwise it says so, and they are gone through as ever.
    const native = nativeCore?.store?.query(components)
    if (native) return native as Iterable<[Entity, ...ReadonlyComponentSchema<T>]>
    return iterateEntitiesWith(...components)
  }

  // The Name component as it was last defined: `defineComponent` works its number out from
  // its name every time it is asked.
  let nameComponent: ReturnType<typeof components.Name> | undefined

  function getEntityOrNullByName<T = string>(value: T) {
    if (!nameComponent || componentsDefinition.get(nameComponent.componentId) !== nameComponent) {
      nameComponent = components.Name({ defineComponent })
    }
    const NameComponent = nameComponent
    // A native core that keeps the component's store finds the entity itself: the one the
    // loop below would come to first.
    const found = nativeCore?.store?.first?.(NameComponent, 'value', value)
    if (found !== undefined) return found as Entity | null
    for (const [entity, name] of getEntitiesWith(NameComponent)) {
      if (name.value === value) return entity
    }
    return null
  }

  function getEntityByName<T = never, K = T>(value: K & (T extends never ? never : string)): Entity {
    const entity = getEntityOrNullByName(value)
    return entity!
  }

  function* getEntitiesByTag(tagName: string): Iterable<Entity> {
    const TagComponent = components.Tags({ defineComponent })
    for (const [entity, component] of getEntitiesWith(TagComponent)) {
      if (entity !== 0 && component.tags?.some((tag) => tag === tagName)) {
        yield entity
      }
    }
  }

  function* getComponentDefGroup<T extends ComponentDefinition<any>[]>(...args: T): Iterable<[Entity, ...T]> {
    const [firstComponentDef, ...componentDefinitions] = args
    for (const [entity] of firstComponentDef.iterator()) {
      let matches = true
      for (const componentDef of componentDefinitions) {
        if (!componentDef.has(entity)) {
          matches = false
          break
        }
      }

      if (matches) {
        yield [entity, ...args]
      }
    }
  }

  function getSystems() {
    return systems.getSystems()
  }

  function componentsIter() {
    return componentsDefinition.values()
  }

  function removeComponentDefinition(componentIdOrName: number | string) {
    if (sealed) throw new Error('Engine is already sealed. No components can be removed at this stage')

    const componentId =
      typeof componentIdOrName === 'number' ? componentIdOrName : componentNumberFromName(componentIdOrName)
    componentsDefinition.delete(componentId)
    componentsChanges += 1
  }

  components.Transform({ defineComponentFromSchema })

  function seal() {
    if (!sealed) {
      sealed = true
    }
  }

  return {
    addEntity,
    removeEntity,
    removeEntityWithChildren,
    addSystem,
    getSystems,
    removeSystem,
    defineComponent,
    defineComponentFromSchema,
    defineValueSetComponentFromSchema,
    getEntitiesWith,
    getComponent,
    getComponentOrNull: getComponentOrNull as IEngine['getComponentOrNull'],
    getEntityOrNullByName,
    getEntityByName,
    getEntitiesByTag,
    removeComponentDefinition,
    registerComponentDefinition,
    entityContainer,
    componentsIter,
    seal,
    useNativeCore,
    componentsVersion: () => componentsChanges
  }
}
/**
 * Internal constructor of new engines, this is an internal API
 *
 * `builtWith` is for an engine given to a bundle of another SDK in place of the bundle's own:
 * what that SDK does that this one does not, for the engine to do as it did.
 * @public
 * @deprecated Prevent manual usage prefer "engine" for scene development
 */
export function Engine(options?: IEngineOptions, builtWith?: BuiltWith): IEngine {
  const partialEngine = preEngine(options, builtWith)
  const onChangeFunction: OnChangeFunction = (entity, operation, component, componentValue) => {
    if (operation === CrdtMessageType.DELETE_ENTITY) {
      for (const component of partialEngine.componentsIter()) {
        component?.__onChangeCallbacks(entity, undefined)
      }
    } else {
      component?.__onChangeCallbacks(entity, componentValue)
    }
    return options?.onChangeFunction(entity, operation, component, componentValue)
  }
  // A core is taken only from the first transport, and not by an engine whose every change is
  // watched: the core's point is that most changes are never looked at from here.
  const crdtSystem = crdtSceneSystem(partialEngine, onChangeFunction, !options?.onChangeFunction, builtWith)

  async function update(dt: number) {
    await crdtSystem.receiveMessages()
    for (const system of partialEngine.getSystems()) {
      const ret: unknown | Promise<unknown> = system.fn(dt)
      checkNotThenable(
        ret,
        `A system (${
          system.name || 'anonymous'
        }) returned a thenable. Systems cannot be async functions. Documentation: https://dcl.gg/sdk/sync-systems`
      )
    }
    // get the deleted entities to send the DeleteEntity CRDT commands
    const deletedEntites = partialEngine.entityContainer.releaseRemovedEntities()

    await crdtSystem.sendMessages(deletedEntites)
  }

  const engineInstance: IEngine = {
    _id: Date.now(),
    addEntity: partialEngine.addEntity,
    removeEntity: partialEngine.removeEntity,
    removeEntityWithChildren: partialEngine.removeEntityWithChildren,
    addSystem: partialEngine.addSystem,
    removeSystem: partialEngine.removeSystem,
    defineComponent: partialEngine.defineComponent,
    defineComponentFromSchema: partialEngine.defineComponentFromSchema,
    defineValueSetComponentFromSchema: partialEngine.defineValueSetComponentFromSchema,
    registerComponentDefinition: partialEngine.registerComponentDefinition,
    getEntitiesWith: partialEngine.getEntitiesWith,
    getComponent: partialEngine.getComponent,
    getComponentOrNull: partialEngine.getComponentOrNull,
    removeComponentDefinition: partialEngine.removeComponentDefinition,
    componentsIter: partialEngine.componentsIter,
    seal: partialEngine.seal,
    getEntityOrNullByName: partialEngine.getEntityOrNullByName,
    getEntityByName: partialEngine.getEntityByName,
    getEntitiesByTag: partialEngine.getEntitiesByTag,
    update,

    RootEntity: 0 as Entity,
    PlayerEntity: 1 as Entity,
    CameraEntity: 2 as Entity,

    // Delegated, not aliased. A detached `entityContainer.getEntityState` reference binds
    // `this` to the engine, so a custom IEntityContainer that uses `this` silently reports the
    // wrong state through the public API while the engine itself, which calls the container
    // directly, reports the right one. Harmless for the built-in closure-based container, but
    // removeEntity now classifies through getEntityState, so the two must never diverge.
    getEntityState: (entity: Entity) => partialEngine.entityContainer.getEntityState(entity),
    addTransport: crdtSystem.addTransport,

    entityContainer: partialEngine.entityContainer
  }

  return engineInstance
}
