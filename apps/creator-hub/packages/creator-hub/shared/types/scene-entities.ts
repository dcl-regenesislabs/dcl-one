/** The most entities one `create_entities` call adds. */
export const MAX_CREATE_ENTITIES = 200;

/** The longest entity name a scene tool accepts. */
export const MAX_ENTITY_NAME_LENGTH = 100;

export const ENTITY_NAME_RULE = `A name holds at most ${MAX_ENTITY_NAME_LENGTH} characters and no ", \\, control characters, U+2028 or U+2029.`;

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

/** Whether a scene tool may give an entity this name. */
export function isSafeEntityName(name: string): boolean {
  return name.length <= MAX_ENTITY_NAME_LENGTH && ![...name].some(isUnsafeNameCharacter);
}

/** One entity of a `create_entities` batch. `parent` is an entity id or `{ entry }`, an earlier entry. */
export type CreateEntitiesEntry = {
  name?: string;
  parent?: number | { entry: number };
  components?: Record<string, Record<string, unknown>>;
};
