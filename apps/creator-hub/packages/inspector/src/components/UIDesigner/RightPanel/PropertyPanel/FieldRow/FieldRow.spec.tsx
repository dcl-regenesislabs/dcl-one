import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { DndProvider } from 'react-dnd';
import { HTML5Backend } from 'react-dnd-html5-backend';
import type { Entity } from '@dcl/ecs';

import type { FieldConfig } from '../field-configs';
import { FieldRow } from './FieldRow';

vi.mock('../../../../../hooks/useAssetOptions', () => ({
  useAssetOptions: () => [],
}));

vi.mock('../../../../../hooks/useAssetImport', () => ({
  useAssetImport: () => ({
    isModalOpen: false,
    isImporting: false,
    pendingAssets: [],
    areAssetsValid: true,
    importError: null,
    startImport: vi.fn(),
    submitImport: vi.fn(),
    cancelImport: vi.fn(),
    isNameAvailable: () => true,
  }),
}));

const FILL: FieldConfig = {
  label: 'Fill',
  componentId: 'core::UiBackground',
  path: 'color',
  kind: 'fill',
  bindable: false,
};

// An Image fill whose path is still empty.
const EMPTY_IMAGE = { texture: { tex: { $case: 'texture', texture: { src: '' } } } };

const REFUSED = "model.glb can't be used here. Use PNG, JPG or JPEG files.";

function Row({ entity }: { entity: number }) {
  return (
    <DndProvider backend={HTML5Backend}>
      <FieldRow
        field={FILL}
        componentValue={EMPTY_IMAGE}
        entity={entity as Entity}
        parentFlexDirection={0}
        overriding={false}
        write={vi.fn()}
      />
    </DndProvider>
  );
}

function dropFile(element: Element, file: File) {
  const init = { dataTransfer: { types: ['Files'], files: [file], dropEffect: 'none' } };
  fireEvent.dragEnter(element, init);
  fireEvent.dragOver(element, init);
  fireEvent.drop(element, init);
}

describe('when a refused file was dropped on the Fill path of one node', () => {
  let rerender: ReturnType<typeof render>['rerender'];

  beforeEach(() => {
    ({ rerender } = render(<Row entity={512} />));
    dropFile(screen.getByText('Path'), new File(['glb'], 'model.glb'));
  });

  afterEach(() => {
    cleanup();
  });

  it('should show why the file was refused', () => {
    expect(screen.queryByText(REFUSED)).not.toBeNull();
  });

  describe('and another node with an empty path is selected', () => {
    beforeEach(() => {
      rerender(<Row entity={513} />);
    });

    it('should not show that message on the other node', () => {
      expect(screen.queryByText('Path')).not.toBeNull();
      expect(screen.queryByText(REFUSED)).toBeNull();
    });
  });
});
