import type { Entity, IEngine, LastWriteWinElementSetComponentDefinition } from '@dcl/ecs';
import { ComponentType, Name as NameEngine, Transform as TransformEngine } from '@dcl/ecs';
import { ReadWriteByteBuffer } from '@dcl/ecs/dist/serialization/ByteBuffer';
import { getCounterComponent } from '@dcl/asset-packs';

import type { Operations } from '../../sdk/operations';
import {
  MAX_ENTITY_NAME_LENGTH,
  requireEntity,
  requireEntityName,
  resolveComponent,
} from './entity-args';

/** The most entities one `create_entities` call adds. */
export const MAX_CREATE_ENTITIES = 200;

const EDITOR_COMPONENT_PREFIX = 'inspector::';

/** An existing entity id, or `{ entry }`: the index of an earlier entry of the same batch. */
export type EntityParent = number | { entry: number };

export type CreateEntitiesEntry = {
  name?: string;
  parent?: EntityParent;
  /** Component name → value, as `set_component` takes them. */
  components?: Record<string, Record<string, unknown>>;
};

export type CreatedEntity = { entity: number; name: string };

type LwwComponent = LastWriteWinElementSetComponentDefinition<unknown>;

export type PlannedEntry = {
  name: string;
  parent: { existing: Entity } | { entry: number };
  components: { component: LwwComponent; value: Record<string, unknown> }[];
};

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/**
 * Checks every entry of a batch against the engine and resolves its parent and components.
 * Throws an error naming the first invalid entry.
 */
export function planCreateEntities(engine: IEngine, entries: unknown): PlannedEntry[] {
  if (!Array.isArray(entries) || entries.length === 0) {
    throw new Error('entities must be a non-empty array. Nothing was created.');
  }
  if (entries.length > MAX_CREATE_ENTITIES) {
    throw new Error(
      `A batch holds at most ${MAX_CREATE_ENTITIES} entities and this one has ${entries.length}; split it into several calls. Nothing was created.`,
    );
  }
  return entries.map((entry: unknown, index) => {
    try {
      return planEntry(engine, entry, index);
    } catch (e) {
      throw entryError(index, isPlainObject(entry) ? entry.name : undefined, e);
    }
  });
}

function entryError(index: number, name: unknown, cause: unknown): Error {
  const shown =
    typeof name === 'string' && name.length > MAX_ENTITY_NAME_LENGTH
      ? `${name.slice(0, MAX_ENTITY_NAME_LENGTH)}…`
      : name;
  const label = typeof shown === 'string' ? ` (${JSON.stringify(shown)})` : '';
  const reason = cause instanceof Error ? cause.message : String(cause);
  return new Error(`Entry ${index}${label}: ${reason} Nothing was created.`);
}

function planEntry(engine: IEngine, entry: unknown, index: number): PlannedEntry {
  if (!isPlainObject(entry)) throw new Error('each entry must be an object.');
  const { name, parent, components } = entry;
  if (name !== undefined && typeof name !== 'string') throw new Error('name must be a string.');
  return {
    name: requireEntityName(name ?? 'Entity'),
    parent: planParent(engine, parent, index),
    components: planComponents(engine, components ?? {}),
  };
}

function planParent(engine: IEngine, parent: unknown, index: number): PlannedEntry['parent'] {
  if (parent === undefined) return { existing: engine.RootEntity };
  if (typeof parent === 'number') return { existing: requireEntity(engine, parent) };
  if (isPlainObject(parent) && Number.isInteger(parent.entry)) {
    const entry = parent.entry as number;
    if (index === 0) {
      throw new Error('the first entry has no earlier entry to parent to; use an entity id.');
    }
    if (entry < 0 || entry >= index) {
      throw new Error(
        `parent { entry: ${entry} } must name an earlier entry of this batch (0 to ${index - 1}).`,
      );
    }
    return { entry };
  }
  throw new Error('parent must be an entity id or { entry: <index of an earlier entry> }.');
}

function planComponents(engine: IEngine, components: unknown): PlannedEntry['components'] {
  if (!isPlainObject(components)) {
    throw new Error('components must be an object of component name → value.');
  }
  const seen = new Set<string>();
  return Object.entries(components).map(([key, value]) => {
    const component = resolveComponent(engine, key);
    if (component === null) throw new Error(`Unknown component "${key}".`);
    if (component.componentType !== ComponentType.LastWriteWinElementSet) {
      throw new Error(`"${key}" cannot be set here: it is not a last-write-wins component.`);
    }
    if (component.componentName.startsWith(EDITOR_COMPONENT_PREFIX)) {
      throw new Error(`"${key}" is an editor component and cannot be set here.`);
    }
    if (component.componentName === NameEngine.componentName) {
      throw new Error('set the name with the entry\'s "name" field, not a Name component.');
    }
    if (seen.has(component.componentName)) {
      throw new Error(`"${key}" sets ${component.componentName} a second time.`);
    }
    seen.add(component.componentName);
    if (!isPlainObject(value)) throw new Error(`the value of "${key}" must be an object.`);
    if (component.componentName === TransformEngine.componentName && 'parent' in value) {
      throw new Error('a Transform value cannot set parent; use the entry\'s "parent" field.');
    }
    assertSerializable(component as LwwComponent, key, value);
    return { component: component as LwwComponent, value };
  });
}

function assertSerializable(component: LwwComponent, key: string, value: Record<string, unknown>) {
  const { schema } = component;
  try {
    schema.serialize(
      (schema.extend ? schema.extend(value) : value) as never,
      new ReadWriteByteBuffer(),
    );
  } catch (e) {
    const reason = e instanceof Error ? e.message : String(e);
    throw new Error(
      `the value of "${key}" does not fit the ${component.componentName} schema (${reason}).`,
    );
  }
}

/**
 * Adds a planned batch to the engine without ticking it and returns the new entities in input
 * order. If an entry fails, removes the entities already added, restores the root `Counter`
 * and throws an error naming the entry.
 */
export function applyCreateEntities(
  engine: IEngine,
  operations: Pick<Operations, 'addChild' | 'addComponent' | 'updateValue' | 'removeEntity'>,
  plan: PlannedEntry[],
): CreatedEntity[] {
  const Name = engine.getComponent(NameEngine.componentName) as typeof NameEngine;
  const Counter = getCounterComponent(engine);
  const counterBefore = Counter.getOrNull(engine.RootEntity);
  const counterValue = counterBefore && { ...counterBefore };
  const created: Entity[] = [];
  let index = 0;
  try {
    for (; index < plan.length; index++) {
      const entry = plan[index];
      const parent =
        'existing' in entry.parent ? entry.parent.existing : created[entry.parent.entry];
      const entity = operations.addChild(parent, entry.name);
      created.push(entity);
      for (const { component, value } of entry.components) {
        if (component.has(entity)) operations.updateValue(component, entity, value);
        else operations.addComponent(entity, component.componentId, value);
      }
    }
  } catch (e) {
    for (const entity of [...created].reverse()) operations.removeEntity(entity);
    const counterNow = Counter.getOrNull(engine.RootEntity);
    if (counterValue) {
      if (counterNow?.value !== counterValue.value) {
        Counter.createOrReplace(engine.RootEntity, counterValue);
      }
    } else if (counterNow) Counter.deleteFrom(engine.RootEntity);
    throw entryError(index, plan[index].name, e);
  }
  return created.map(entity => ({ entity: entity as number, name: Name.get(entity).value }));
}
