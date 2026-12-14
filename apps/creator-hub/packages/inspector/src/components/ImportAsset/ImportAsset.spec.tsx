import React from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { DndProvider } from 'react-dnd';
import { HTML5Backend } from 'react-dnd-html5-backend';

import type { FieldModeProps } from './types';
import ImportAsset from './ImportAsset';

const mocks = vi.hoisted(() => ({ startImport: vi.fn() }));

vi.mock('../../hooks/useAssetImport', () => ({
  useAssetImport: () => ({
    isModalOpen: false,
    isImporting: false,
    pendingAssets: [],
    areAssetsValid: true,
    importError: null,
    startImport: mocks.startImport,
    submitImport: vi.fn(),
    cancelImport: vi.fn(),
    isNameAvailable: () => true,
  }),
}));

const REFUSED = "notes.txt can't be used here. Use PNG files.";

type FieldProps = Omit<FieldModeProps, 'mode'>;

function Field(props: FieldProps) {
  return (
    <DndProvider backend={HTML5Backend}>
      <ImportAsset
        mode="field"
        label="Path"
        accept={['.png']}
        {...props}
      />
    </DndProvider>
  );
}

function fileDrag(file: File) {
  return { dataTransfer: { types: ['Files'], files: [file], dropEffect: 'none' } };
}

// A file dragged from the computer enters the field and is dropped on the given element.
function dropFile(element: Element, file: File) {
  fireEvent.dragEnter(element, fileDrag(file));
  fireEvent.dragOver(element, fileDrag(file));
  fireEvent.drop(element, fileDrag(file));
}

const label = () => screen.getByText('Path');
const message = (text: string) => screen.queryByText(text);

describe('ImportAsset in field mode', () => {
  beforeEach(() => {
    mocks.startImport.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    mocks.startImport.mockReset();
  });

  describe('when a file the field takes is dropped on its label', () => {
    it('should import it, since the whole field is the drop target', () => {
      const file = new File(['png'], 'logo.png', { type: 'image/png' });
      render(<Field value="" />);

      dropFile(label(), file);

      expect(mocks.startImport).toHaveBeenCalledWith([file]);
    });
  });

  describe('when a file the field does not take is dropped on it', () => {
    let rerender: ReturnType<typeof render>['rerender'];

    beforeEach(() => {
      ({ rerender } = render(<Field value="" />));
      dropFile(label(), new File(['text'], 'notes.txt', { type: 'text/plain' }));
    });

    it('should show why the file was refused and import nothing', () => {
      expect(message(REFUSED)).not.toBeNull();
      expect(mocks.startImport).not.toHaveBeenCalled();
    });

    it('should clear the message once the field takes a value', () => {
      rerender(<Field value="assets/images/logo.png" />);

      expect(message(REFUSED)).toBeNull();
    });

    it('should show a newer error from the parent in its place', () => {
      rerender(
        <Field
          value=""
          error="Path is too long"
        />,
      );

      expect(message(REFUSED)).toBeNull();
      expect(message('Path is too long')).not.toBeNull();
    });

    it('should clear the message when another file is dragged over the field', () => {
      const file = new File(['png'], 'logo.png', { type: 'image/png' });
      fireEvent.dragEnter(label(), fileDrag(file));
      const shown = message(REFUSED);
      // End the drag before asserting, or the backend stays set up for the next test.
      fireEvent.drop(label(), fileDrag(file));

      expect(shown).toBeNull();
    });
  });

  describe('when the field is disabled', () => {
    it('should take no file, leaving the drop to the editor-wide importer', () => {
      render(
        <Field
          value=""
          disabled
        />,
      );

      dropFile(label(), new File(['png'], 'logo.png', { type: 'image/png' }));

      expect(mocks.startImport).not.toHaveBeenCalled();
    });
  });
});
