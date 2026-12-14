import { transform } from 'esbuild';
import { describe, expect, it } from 'vitest';

import { createEngineContext } from './engine';
import { dumpEngineToComposite, entityNamesSource } from './engine-to-composite';

describe('dumpEngineToComposite', () => {
  describe('when an entity carries the editor-only Selection component', () => {
    // Guards the exact spelling in `ignoreComponentNames`: a one-colon typo matches
    // nothing and leaks gizmo state into every shipped scene.
    it('should not serialize it into the composite', () => {
      const { engine, components } = createEngineContext();
      const entity = engine.addEntity();
      components.Selection.create(entity, { gizmo: 1 });

      const composite = dumpEngineToComposite(engine, 'json');

      expect(composite.components.map(c => c.name)).not.toContain('inspector::Selection');
    });

    it('should still serialize the other inspector components on that entity', () => {
      const { engine, components } = createEngineContext();
      const entity = engine.addEntity();
      components.Selection.create(entity, { gizmo: 1 });
      components.Lock.create(entity, { value: true });

      const composite = dumpEngineToComposite(engine, 'json');

      expect(composite.components.map(c => c.name)).toContain('inspector::Lock');
    });
  });
});

describe('entityNamesSource', () => {
  async function compile(names: string[]): Promise<Record<string, string>> {
    const { code } = await transform(entityNamesSource(names, 'EntityNames'), {
      loader: 'ts',
      format: 'cjs',
    });
    const module = { exports: {} as Record<string, Record<string, string>> };
    new Function('module', 'exports', code)(module, module.exports);
    return module.exports.EntityNames;
  }

  describe('when names hold quotes, backslashes, line breaks or code', () => {
    const names = [
      'Sign "Welcome"',
      'back\\slash\\',
      'line\nbreak\r',
      'para\u2028graph\u2029',
      'x", evil = (()=>{})(), y = "',
      '"}; globalThis.__entityNamesInjected = true; enum Z { y = "',
      'Tree',
    ];

    it('should compile to an enum whose values are exactly the names', async () => {
      const values = await compile(names);

      expect(Object.values(values).sort()).toEqual([...names].sort());
    });

    it('should run no code a name carries', async () => {
      await compile(names);

      expect((globalThis as Record<string, unknown>).__entityNamesInjected).toBeUndefined();
    });

    it('should write no raw line or paragraph separator', () => {
      expect(entityNamesSource(names, 'EntityNames')).not.toMatch(/[\u2028\u2029]/);
    });
  });

  describe('when names reduce to the same key', () => {
    it('should give each its own identifier key', async () => {
      const values = await compile(['3 Trees', 'Lamp (1)', 'Lamp [1]', 'Lamp_1_']);

      expect(values).toEqual({
        _3_Trees: '3 Trees',
        Lamp__1_: 'Lamp (1)',
        Lamp__1__1: 'Lamp [1]',
        Lamp_1_: 'Lamp_1_',
      });
    });
  });
});
