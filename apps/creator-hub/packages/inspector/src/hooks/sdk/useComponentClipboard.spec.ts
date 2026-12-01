import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { renderHook } from '@testing-library/react';
import type { Entity, IEngine } from '@dcl/ecs';
import { Engine } from '@dcl/ecs';

import type { EditorComponents, SdkComponents } from '../../lib/sdk/components';
import { createComponents, createEditorComponents } from '../../lib/sdk/components';
import { resetComponent, resetScript } from '../../lib/sdk/operations/reset-component';
import { matchesSchemaShape, useComponentClipboard } from './useComponentClipboard';

const mocks = vi.hoisted(() => ({
  sdk: undefined as unknown,
  dispatch: vi.fn(),
  pushNotification: vi.fn(),
  getAssetData: vi.fn(),
}));

vi.mock('./useSdk', () => ({ useSdk: () => mocks.sdk }));
vi.mock('../useSnackbar', () => ({
  useSnackbar: () => ({ pushNotification: mocks.pushNotification }),
}));
vi.mock('../../redux/data-layer', () => ({
  getDataLayerInterface: () => ({ getAssetData: mocks.getAssetData }),
}));

// `matchesSchemaShape` guards clipboard paste: a payload's field types must be
// runtime-compatible with a fresh component schema default before it is written
// into the CRDT, so a crafted clipboard value can't crash the PB serializer
// per-tick (the "Cannot convert … to a BigInt" class — see the hook comment).
describe('matchesSchemaShape', () => {
  // Mirrors the shape of a core::UiTransform default (numbers + nested map).
  const defaults = {
    width: 0,
    height: 0,
    display: 0, // enum-int, defaults to a number
    positionType: 0,
    position: { top: 0, right: 0, bottom: 0, left: 0 },
    flexGrow: 0,
  };

  describe('when the payload matches the schema types', () => {
    it('accepts a well-typed partial value', () => {
      expect(matchesSchemaShape({ width: 100, height: 50 }, defaults)).toBe(true);
    });

    it('accepts a nested map with correct leaf types', () => {
      expect(matchesSchemaShape({ position: { top: 5, left: 10 } }, defaults)).toBe(true);
    });

    it('ignores keys absent from the schema default', () => {
      // Unknown keys are dropped by the serializer anyway — they must not fail.
      expect(matchesSchemaShape({ width: 1, __unknown: 'x' }, defaults)).toBe(true);
    });
  });

  describe('when the payload has a mistyped field', () => {
    it('rejects a string where a number is expected', () => {
      // The finding's exact example.
      expect(matchesSchemaShape({ width: 'notanumber' }, defaults)).toBe(false);
    });

    it('rejects a non-finite number', () => {
      expect(matchesSchemaShape({ height: Number.POSITIVE_INFINITY }, defaults)).toBe(false);
    });

    it('rejects a mistyped leaf inside a nested map', () => {
      expect(matchesSchemaShape({ position: { top: 'x' } }, defaults)).toBe(false);
    });

    it('rejects an array where a map is expected', () => {
      expect(matchesSchemaShape({ position: [1, 2, 3] }, defaults)).toBe(false);
    });
  });

  describe('when the payload is not a plain object', () => {
    it('rejects arrays, primitives, and null', () => {
      expect(matchesSchemaShape([1, 2], defaults)).toBe(false);
      expect(matchesSchemaShape('nope', defaults)).toBe(false);
      expect(matchesSchemaShape(null, defaults)).toBe(false);
    });
  });
});

describe('useComponentClipboard reset', () => {
  let engine: IEngine;
  let components: SdkComponents & EditorComponents;
  let entities: Entity[];

  const scriptSource = (params: string) => `
export class TestScript {
  constructor(public src: string, public entity: Entity, ${params}) {}
}
`;
  const scriptWith = (speed: number) => ({
    value: [
      {
        path: 'assets/scripts/Door.tsx',
        priority: 0,
        layout: JSON.stringify({
          params: { speed: { type: 'number', value: speed, optional: true } },
          actions: [],
        }),
      },
    ],
  });
  const speedOf = (entity: Entity) =>
    JSON.parse(components.Script.get(entity).value[0].layout!).params.speed.value;

  beforeEach(() => {
    engine = Engine();
    components = { ...createComponents(engine), ...createEditorComponents(engine) };
    entities = [engine.addEntity(), engine.addEntity()];
    mocks.sdk = {
      engine,
      components,
      operations: {
        resetComponent: resetComponent(engine),
        resetScript: resetScript(engine),
        dispatch: mocks.dispatch,
      },
    };
  });

  afterEach(() => {
    mocks.dispatch.mockReset();
    mocks.pushNotification.mockReset();
    mocks.getAssetData.mockReset();
  });

  describe('when several entities with a TextShape are reset', () => {
    beforeEach(async () => {
      for (const entity of entities) components.TextShape.create(entity, { text: 'Hi', font: 2 });
      const { result } = renderHook(() => useComponentClipboard(entities, components.TextShape));
      await result.current.onResetValues();
    });

    it('should reset every entity', () => {
      for (const entity of entities) {
        expect(components.TextShape.get(entity)).toMatchObject({ text: '', font: 0 });
      }
    });

    it('should commit them as one undo step', () => {
      expect(mocks.dispatch).toHaveBeenCalledTimes(1);
    });
  });

  describe.each(['Actions', 'Triggers', 'States'] as const)('when the component is %s', name => {
    it('should not offer a reset', () => {
      const { result } = renderHook(() => useComponentClipboard(entities[0], components[name]));
      expect(result.current.canReset).toBe(false);
    });
  });

  describe('when several entities running the same script are reset', () => {
    beforeEach(async () => {
      for (const entity of entities) components.Script.create(entity, scriptWith(9));
      mocks.getAssetData.mockResolvedValue({
        data: new TextEncoder().encode(scriptSource('public speed: number = 3,')),
      });
      const { result } = renderHook(() => useComponentClipboard(entities, components.Script));
      await result.current.onResetValues();
    });

    it('should read the script once', () => {
      expect(mocks.getAssetData).toHaveBeenCalledTimes(1);
      expect(mocks.getAssetData).toHaveBeenCalledWith({ path: 'assets/scripts/Door.tsx' });
    });

    it('should return every entity to the defaults the script declares', () => {
      for (const entity of entities) expect(speedOf(entity)).toBe(3);
    });

    it('should commit them as one undo step', () => {
      expect(mocks.dispatch).toHaveBeenCalledTimes(1);
    });
  });

  describe('when a script cannot be read', () => {
    beforeEach(async () => {
      for (const entity of entities) components.Script.create(entity, scriptWith(9));
      mocks.getAssetData.mockRejectedValue(new Error('missing'));
      vi.spyOn(console, 'error').mockImplementation(() => {});
      const { result } = renderHook(() => useComponentClipboard(entities, components.Script));
      await result.current.onResetValues();
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it('should leave every entity as it was', () => {
      for (const entity of entities) expect(speedOf(entity)).toBe(9);
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });

    it('should report the failure', () => {
      expect(mocks.pushNotification).toHaveBeenCalledWith('error', 'Failed to reset values');
    });
  });

  describe('when a script has a syntax error', () => {
    beforeEach(async () => {
      for (const entity of entities) components.Script.create(entity, scriptWith(9));
      mocks.getAssetData.mockResolvedValue({
        data: new TextEncoder().encode(scriptSource('public speed: number = 3,') + '\n}{'),
      });
      vi.spyOn(console, 'error').mockImplementation(() => {});
      const { result } = renderHook(() => useComponentClipboard(entities, components.Script));
      await result.current.onResetValues();
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it('should leave every entity as it was', () => {
      for (const entity of entities) expect(speedOf(entity)).toBe(9);
      expect(mocks.dispatch).not.toHaveBeenCalled();
    });

    it('should report the failure instead of a reset', () => {
      expect(mocks.pushNotification).toHaveBeenCalledWith('error', 'Failed to reset values');
      expect(mocks.pushNotification).not.toHaveBeenCalledWith('success', expect.anything());
    });
  });
});
