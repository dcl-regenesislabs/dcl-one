import { describe, expect, it } from 'vitest';

import { DCL_SYSTEM_PROMPT } from '../src/modules/ai-prompt';

describe('when the assistant decides where scene content goes', () => {
  it('should send static content through the scene tools, preferring the batch tool', () => {
    expect(DCL_SYSTEM_PROMPT).toMatch(/static content goes into the scene through the scene tools/);
    expect(DCL_SYSTEM_PROMPT).toMatch(/For more than a few entities use create_entities/);
  });

  it('should keep src/ for behaviour and runtime-spawned entities', () => {
    expect(DCL_SYSTEM_PROMPT).toMatch(/src\/ is for behaviour/);
    expect(DCL_SYSTEM_PROMPT).toMatch(/entities the scene spawns at runtime/);
  });

  it('should have code look authored entities up by name instead of recreating them', () => {
    expect(DCL_SYSTEM_PROMPT).toMatch(/looks it up by name, never recreates it/);
    expect(DCL_SYSTEM_PROMPT).toContain('engine.getEntityOrNullByName(EntityNames.');
  });

  it('should list create_entities among the scene tools', () => {
    expect(DCL_SYSTEM_PROMPT).toMatch(/^- create_entities — /m);
  });
});
