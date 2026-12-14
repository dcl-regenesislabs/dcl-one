import React from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { DndProvider } from 'react-dnd';
import { HTML5Backend } from 'react-dnd-html5-backend';
import type { Entity } from '@dcl/ecs';

import SceneInspector from './SceneInspector';

const mocks = vi.hoisted(() => ({
  sdk: {
    components: { Scene: { componentId: 1 } },
    operations: { updateValue: () => {}, dispatch: async () => {} },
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
  useComponentInput: () => ({
    getInputProps: () => ({ value: '', onChange: () => {} }),
  }),
}));
vi.mock('../../../hooks/sdk/useComponentValue', () => ({
  useComponentValue: () => [{ skyboxConfig: {}, layout: undefined }, () => {}],
}));
vi.mock('../../../hooks/useAssetOptions', () => ({ useAssetOptions: () => [] }));
vi.mock('../../../hooks/useAssetUrl', () => ({ useAssetUrl: () => undefined }));
vi.mock('../../../hooks/useAssetImport', () => ({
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
vi.mock('../../../redux/ui', async importOriginal => {
  const { SceneInspectorTab } = await import('../../../redux/ui/types');
  return {
    ...(await importOriginal<object>()),
    getHiddenSceneInspectorTabs: () => ({}),
    getSelectedSceneInspectorTab: () => SceneInspectorTab.DETAILS,
  };
});
vi.mock('../../../redux/hooks', () => ({
  useAppDispatch: () => vi.fn(),
  useAppSelector: (selector: () => unknown) => selector(),
}));
vi.mock('../../Container', () => ({
  Container: ({ children }: { children: React.ReactNode }) => <>{children}</>,
}));
vi.mock('./SceneInfoInput', () => ({ SceneInfoInput: () => null }));
vi.mock('./Layout', () => ({ Layout: () => null }));

function renderInspector() {
  return render(
    <DndProvider backend={HTML5Backend}>
      <SceneInspector entity={512 as Entity} />
    </DndProvider>,
  );
}

const thumbnailLabel = () =>
  screen.getByText(
    (_, element) => element?.tagName === 'LABEL' && element.textContent?.trim() === 'Thumbnail',
  );

describe('SceneInspector', () => {
  afterEach(cleanup);

  describe('when the Details tab is open', () => {
    it('should label the thumbnail field with its info button', () => {
      renderInspector();

      expect(
        within(thumbnailLabel()).getByRole('button', { name: 'Thumbnail format' }),
      ).toBeTruthy();
    });

    it('should give the format guidance in the tooltip when the pointer is on the button', () => {
      renderInspector();

      fireEvent(
        screen.getByRole('button', { name: 'Thumbnail format' }),
        new MouseEvent('mouseenter'),
      );

      expect(screen.getByRole('tooltip').textContent).toContain('16:9 aspect ratio');
      expect(screen.getByRole('tooltip').textContent).toContain('1920×1080px');
    });

    it('should give the format guidance in the tooltip when keyboard focus reaches the button', () => {
      renderInspector();

      act(() => {
        screen.getByRole('button', { name: 'Thumbnail format' }).focus();
      });

      expect(screen.getByRole('tooltip').textContent).toContain('1920×1080px');
    });

    it('should show no caption under the thumbnail', () => {
      const { container } = renderInspector();

      expect(container.querySelector('.ThumbnailPreviewCaption')).toBeNull();
    });
  });
});
