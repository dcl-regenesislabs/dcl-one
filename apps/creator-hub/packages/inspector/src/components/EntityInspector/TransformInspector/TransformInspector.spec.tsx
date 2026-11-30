import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render } from '@testing-library/react';
import type { Entity } from '@dcl/ecs';

import TransformInspector from './TransformInspector';
import type { TransformPreview } from './useTransformPreview';

const STORED: Record<string, string> = {
  'position.x': '1.00',
  'position.y': '0.00',
  'position.z': '0.00',
  'rotation.x': '180.00',
  'rotation.y': '0.00',
  'rotation.z': '0.00',
  'scale.x': '1.00',
  'scale.y': '1.00',
  'scale.z': '1.00',
};

const mocks = vi.hoisted(() => ({
  preview: null as TransformPreview | null,
  clearPreview: vi.fn(),
  storedFocus: vi.fn(),
  sdk: {
    components: {
      Transform: { componentId: 1, has: () => true, getOrNull: () => null },
      TransformConfig: { componentId: 2, getOrNull: () => ({}) },
    },
    operations: { addComponent: vi.fn() },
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
vi.mock('../../../hooks/sdk/useComponentInput', () => ({
  isValidNumericInput: () => true,
  useComponentInput: () => ({ getInputProps: () => ({ value: false }) }),
  useMultiComponentInput: () => ({
    getInputProps: (path: string) => ({
      value: STORED[path],
      onChange: vi.fn(),
      onFocus: mocks.storedFocus,
    }),
  }),
}));
vi.mock('./useTransformPreview', () => ({
  useTransformPreview: () => ({ preview: mocks.preview, clearPreview: mocks.clearPreview }),
}));
vi.mock('../../Container', () => ({
  Container: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock('./Link', () => ({ Link: () => null }));
vi.mock('../../ui', () => ({
  InfoTooltip: () => null,
  Label: () => null,
  TextField: ({ value, onFocus }: { value: string; onFocus: React.FocusEventHandler }) => (
    <input
      value={value}
      onFocus={onFocus}
      readOnly
    />
  ),
}));

const FIELDS = Object.keys(STORED);

function renderFields() {
  const { container } = render(<TransformInspector entities={[512 as Entity]} />);
  const inputs = [...container.querySelectorAll('input')];
  return Object.fromEntries(FIELDS.map((path, index) => [path, inputs[index]]));
}

describe('TransformInspector live values', () => {
  beforeEach(() => {
    mocks.preview = null;
    mocks.clearPreview.mockReset();
    mocks.storedFocus.mockReset();
  });

  afterEach(cleanup);

  describe('when no drag is in progress', () => {
    it('should show the stored values', () => {
      const fields = renderFields();

      expect(FIELDS.map(path => fields[path].value)).toEqual(Object.values(STORED));
    });
  });

  describe('when a drag changes the position', () => {
    it('should show the live position and keep the typed rotation and scale', () => {
      mocks.preview = { position: { x: '2.50', y: '0.00', z: '0.00' } };

      const fields = renderFields();

      expect(fields['position.x'].value).toBe('2.50');
      expect(fields['rotation.x'].value).toBe('180.00');
      expect(fields['scale.x'].value).toBe('1.00');
    });
  });

  describe('when a field takes focus during a drag', () => {
    it('should drop the preview and still run the input focus handler', () => {
      mocks.preview = { position: { x: '2.50', y: '0.00', z: '0.00' } };
      const fields = renderFields();

      fireEvent.focus(fields['position.x']);

      expect(mocks.clearPreview).toHaveBeenCalledTimes(1);
      expect(mocks.storedFocus).toHaveBeenCalledTimes(1);
    });
  });
});
