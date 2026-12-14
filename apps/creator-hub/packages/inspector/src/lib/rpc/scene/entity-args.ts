import type { Entity, IEngine } from '@dcl/ecs';
import { EntityState } from '@dcl/ecs';

/** The longest entity name a scene tool accepts. */
export const MAX_ENTITY_NAME_LENGTH = 100;

/** The id as an Entity; throws unless it is the root or an entity in use. */
export function requireEntity(engine: IEngine, id: number): Entity {
  const entity = id as Entity;
  if (entity === engine.RootEntity) return entity;
  if (engine.getEntityState(entity) === EntityState.UsedEntity) return entity;
  throw new Error(`No entity with id ${id} exists in the scene.`);
}

function isUnsafeNameCharacter(char: string): boolean {
  const code = char.charCodeAt(0);
  return (
    char === '"' ||
    char === '\\' ||
    code <= 0x1f ||
    code === 0x7f ||
    code === 0x2028 ||
    code === 0x2029
  );
}

/**
 * The name; throws when it is longer than `MAX_ENTITY_NAME_LENGTH` or holds `"`, `\`, a control
 * character, U+2028 or U+2029.
 */
export function requireEntityName(name: string): string {
  if (name.length > MAX_ENTITY_NAME_LENGTH) {
    throw new Error(
      `The name has ${name.length} characters; a name holds at most ${MAX_ENTITY_NAME_LENGTH}.`,
    );
  }
  if ([...name].some(isUnsafeNameCharacter)) {
    throw new Error('A name cannot hold ", \\, control characters, U+2028 or U+2029.');
  }
  return name;
}

/**
 * The component registered under a full name ("core::Transform"), a short name ("Transform") or
 * a numeric id, or null.
 */
export function resolveComponent(engine: IEngine, nameOrId: string) {
  try {
    return engine.getComponent(nameOrId);
  } catch {
    /* not an exact registered name */
  }
  const asNum = Number(nameOrId);
  if (Number.isFinite(asNum)) {
    try {
      return engine.getComponent(asNum);
    } catch {
      /* not a valid id */
    }
  }
  for (const comp of engine.componentsIter()) {
    if (comp.componentName === nameOrId || comp.componentName.split('::').pop() === nameOrId) {
      return comp;
    }
  }
  return null;
}
