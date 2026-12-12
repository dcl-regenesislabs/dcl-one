import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import type { Entity, PBMeshRenderer } from '@dcl/ecs';

import MeshRendererInspector from './MeshRendererInspector';
import { SHAPES } from './utils';

const mocks = vi.hoisted(() => ({
  initial: {} as PBMeshRenderer,
  setValue: vi.fn(),
  sdk: {
    components: { MeshRenderer: { componentId: 1 } },
    operations: { removeComponent: () => {}, dispatch: async () => {} },
  },
}));

vi.mock('../../../hoc/withSdk', () => ({
  withSdk:
    <P,>(Component: React.FC<P & { sdk: unknown }>) =>
    (props: P) => (
      <Component
        {...props}
        sdk={mocks.sdk}
      />
    ),
}));
vi.mock('../../../hooks/sdk/useHasComponent', () => ({ useHasComponent: () => true }));
vi.mock('../../../hooks/sdk/useComponentValue', async () => {
  const { useState } = await import('react');
  return {
    getComponentValue: () => null,
    isLastWriteWinComponent: () => true,
    useComponentValue: () => {
      const [value, setValue] = useState(mocks.initial);
      const write = (next: PBMeshRenderer) => {
        mocks.setValue(next);
        setValue(next);
      };
      const isEqual = (next: PBMeshRenderer) => JSON.stringify(next) === JSON.stringify(value);
      return [value, write, isEqual];
    },
  };
});
vi.mock('../../Container', () => ({
  Container: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));

const shape = () => screen.getByRole('combobox', { name: 'Shape', hidden: true });

describe('MeshRendererInspector shape selector', () => {
  beforeEach(() => {
    mocks.setValue.mockReset();
  });

  afterEach(cleanup);

  describe('when the mesh comes from a glTF file', () => {
    beforeEach(() => {
      mocks.initial = {
        mesh: { $case: 'gltf', gltf: { gltfSrc: 'models/shapes.glb', name: 'Cone' } },
      };
      render(<MeshRendererInspector entity={512 as Entity} />);
    });

    it('should show the shape, the path and the mesh name as read-only', () => {
      expect(shape().getAttribute('aria-disabled')).toBe('true');
      expect(shape().textContent).toContain('Gltf');
      const path = screen.getByLabelText('Path') as HTMLInputElement;
      expect(path.disabled).toBe(true);
      expect(path.value).toBe('models/shapes.glb');
      const name = screen.getByLabelText('Mesh name') as HTMLInputElement;
      expect(name.disabled).toBe(true);
      expect(name.value).toBe('Cone');
    });

    it('should not open the shape list or write the component', () => {
      // The opening keys. A disabled selector takes no pointer event in the app (style sheet).
      shape().focus();
      fireEvent.keyDown(shape(), { key: 'Enter' });
      fireEvent.keyDown(shape(), { key: 'ArrowDown' });

      expect(shape().getAttribute('aria-expanded')).toBe('false');
      expect(screen.queryByRole('listbox', { hidden: true })).toBeNull();
      expect(mocks.setValue).not.toHaveBeenCalled();
    });
  });

  describe('when the mesh is a primitive shape', () => {
    beforeEach(() => {
      mocks.initial = { mesh: { $case: 'box', box: { uvs: [] } } };
      render(<MeshRendererInspector entity={512 as Entity} />);
    });

    it('should list the primitive shapes, without Gltf', () => {
      expect(shape().getAttribute('aria-disabled')).toBeNull();
      fireEvent.keyDown(shape(), { key: 'Enter' });

      const options = within(screen.getByRole('listbox', { hidden: true })).getAllByRole('option', {
        hidden: true,
      });
      expect(options.map(option => option.textContent)).toEqual(SHAPES.map(s => s.label));
      expect(options.map(option => option.textContent)).not.toContain('Gltf');
    });

    it('should write the shape that the creator selects', () => {
      shape().focus();
      fireEvent.keyDown(shape(), { key: 'Enter' });
      fireEvent.keyDown(shape(), { key: 'ArrowDown' });
      fireEvent.keyDown(shape(), { key: 'Enter' });

      expect(mocks.setValue).toHaveBeenCalledTimes(1);
      expect(mocks.setValue.mock.lastCall?.[0]).toEqual({ mesh: { $case: 'sphere', sphere: {} } });
    });
  });
});
