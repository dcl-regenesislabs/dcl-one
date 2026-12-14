import { beforeEach, describe, expect, it, vi } from 'vitest';
import type React from 'react';
import { act, renderHook } from '@testing-library/react';
import { Engine, components } from '@dcl/ecs';
import type { Entity, PBMaterial } from '@dcl/ecs';

import { useMultiComponentInput } from '../../../hooks/sdk/useComponentInput';
import type { Component } from '../../../lib/sdk/components';
import { fromMaterial, toMaterial, isValidMaterial } from './utils';

// The inspector writes through the SDK operations; here they write to the engine of the test.
vi.mock('../../../hooks/sdk/useSdk', () => ({
  useSdk: () => ({
    operations: {
      updateValue: (
        component: { createOrReplace(entity: Entity, value: unknown): void },
        entity: Entity,
        value: unknown,
      ) => component.createOrReplace(entity, value),
      dispatch: async () => {},
    },
  }),
}));
vi.mock('../../../hooks/sdk/useChange', () => ({ useChange: () => {} }));

const gltf = { gltfSrc: 'models/shapes.glb', name: 'Glass' };

// The same hook call as `MaterialInspector.tsx`, for the selected entities.
function selectMaterials(values: PBMaterial[]) {
  const engine = Engine();
  const Material = components.Material(engine);
  const entities = values.map(value => {
    const entity = engine.addEntity();
    Material.create(entity, value);
    return entity;
  });
  const { result } = renderHook(() =>
    useMultiComponentInput(
      entities,
      Material as unknown as Component<PBMaterial>,
      fromMaterial,
      toMaterial,
      { validateInput: isValidMaterial },
    ),
  );
  const change = (path: string, value: string) =>
    act(() => {
      result.current.getInputProps(path as never).onChange!({
        target: { value },
      } as React.ChangeEvent<HTMLInputElement>);
    });
  return { entities, Material, change };
}

describe('when a field changes on materials that have a gltf source', () => {
  let selection: ReturnType<typeof selectMaterials>;

  beforeEach(() => {
    selection = selectMaterials([
      { material: { $case: 'pbr', pbr: { metallic: 0.5 } }, gltf },
      { material: { $case: 'pbr', pbr: { metallic: 0.5 } } },
    ]);
  });

  it('should save the field and keep the gltf source of each material', () => {
    selection.change('metallic', '0.9');

    const [withGltf, withoutGltf] = selection.entities.map(e => selection.Material.get(e));
    expect(withGltf.material).toMatchObject({ $case: 'pbr', pbr: { metallic: 0.9 } });
    expect(withGltf.gltf).toEqual(gltf);
    expect(withoutGltf.material).toMatchObject({ $case: 'pbr', pbr: { metallic: 0.9 } });
    expect(withoutGltf.gltf).toBeUndefined();
  });
});
