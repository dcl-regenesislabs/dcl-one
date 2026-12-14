import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';

import type { ProjectFiles } from '../../redux/app';
import UnpublishedAssetModal, { getAssetsDestination } from './UnpublishedAssetModal';

const mocks = vi.hoisted(() => ({
  dispatch: vi.fn(),
  savePublishRules: vi.fn(async (_rules: string) => undefined),
  transferMany: vi.fn(async (_paths: string[], _options: unknown) => [
    'assets/prototypes/rock.glb',
  ]),
  hasSceneClient: true,
  notice: null as string | null,
  projectFiles: undefined as ProjectFiles | undefined,
}));

vi.mock('../../lib/rpc/scene', () => ({
  getSceneClient: () =>
    mocks.hasSceneClient ? { savePublishRules: mocks.savePublishRules } : undefined,
}));

vi.mock('../../redux/data-layer', () => ({
  getAssetCatalog: () => ({ type: 'data-layer/getAssetCatalog' }),
}));

vi.mock('../ProjectAssetExplorer/useAssetOperations', () => ({
  useAssetOperations: () => ({ transferMany: mocks.transferMany }),
}));

vi.mock('../../redux/hooks', () => ({
  useAppDispatch: () => mocks.dispatch,
  useAppSelector: (selector: (state: unknown) => unknown) =>
    selector({
      app: { projectFiles: mocks.projectFiles, thumbnails: [] },
      ui: { unpublishedAssetNotice: mocks.notice },
    }),
}));

const dispatched = () => mocks.dispatch.mock.calls.map(([action]) => action);

beforeEach(() => {
  mocks.dispatch.mockClear();
  mocks.savePublishRules.mockReset();
  mocks.savePublishRules.mockResolvedValue(undefined);
  mocks.transferMany.mockReset();
  mocks.transferMany.mockResolvedValue(['assets/prototypes/rock.glb']);
  mocks.hasSceneClient = true;
  mocks.notice = null;
  mocks.projectFiles = undefined;
});

afterEach(cleanup);

describe('getAssetsDestination', () => {
  it('should keep the folders of the path inside assets/', () => {
    expect(getAssetsDestination('prototypes/rock.glb')).toBe('assets/prototypes');
    expect(getAssetsDestination('rock.glb')).toBe('assets');
  });
});

describe('UnpublishedAssetModal', () => {
  describe('when no file is noticed', () => {
    it('should render nothing', () => {
      render(<UnpublishedAssetModal />);
      expect(screen.queryByRole('dialog')).toBeNull();
    });
  });

  describe('when a file outside assets/ is left out', () => {
    beforeEach(() => {
      mocks.notice = 'prototypes/rock.glb';
      mocks.projectFiles = { paths: ['prototypes/rock.glb'], dclIgnore: '/prototypes/\n' };
    });

    it('should offer to move it to the assets folder', () => {
      render(<UnpublishedAssetModal />);
      expect(screen.getByRole('button', { name: 'Move to assets folder' })).toBeTruthy();
      expect(screen.queryByRole('button', { name: 'Include when publishing' })).toBeNull();
    });

    it('should move it and close once the move is done', async () => {
      render(<UnpublishedAssetModal />);
      fireEvent.click(screen.getByRole('button', { name: 'Move to assets folder' }));

      await waitFor(() =>
        expect(dispatched()).toContainEqual(expect.objectContaining({ payload: { path: null } })),
      );
      expect(mocks.transferMany).toHaveBeenCalledExactlyOnceWith(['prototypes/rock.glb'], {
        targetFolder: 'assets/prototypes',
        move: true,
      });
    });

    describe('and the move fails', () => {
      it('should stay open and say so', async () => {
        mocks.transferMany.mockResolvedValue([]);
        render(<UnpublishedAssetModal />);
        fireEvent.click(screen.getByRole('button', { name: 'Move to assets folder' }));

        expect((await screen.findByRole('alert')).textContent).toBe(
          'Could not move it to assets/prototypes/.',
        );
        expect(mocks.dispatch).not.toHaveBeenCalled();
        expect(
          (screen.getByRole('button', { name: 'Move to assets folder' }) as HTMLButtonElement)
            .disabled,
        ).toBe(false);
      });
    });
  });

  describe('when a file inside assets/ is left out by its own rule', () => {
    beforeEach(() => {
      mocks.notice = 'assets/rock.glb';
      mocks.projectFiles = { paths: ['assets/rock.glb'], dclIgnore: '*.psd\n/assets/rock.glb\n' };
    });

    it('should save the rules that include it, show them and close', async () => {
      render(<UnpublishedAssetModal />);
      fireEvent.click(screen.getByRole('button', { name: 'Include when publishing' }));

      await waitFor(() =>
        expect(dispatched()).toContainEqual(expect.objectContaining({ payload: { path: null } })),
      );
      expect(mocks.savePublishRules).toHaveBeenCalledExactlyOnceWith('*.psd\n');
      expect(dispatched()).toContainEqual(expect.objectContaining({ payload: '*.psd\n' }));
    });

    describe('and saving the rules fails', () => {
      beforeEach(() => {
        mocks.savePublishRules.mockRejectedValue(new Error('disk full'));
      });

      it('should stay open, show the error and apply nothing', async () => {
        render(<UnpublishedAssetModal />);
        fireEvent.click(screen.getByRole('button', { name: 'Include when publishing' }));

        expect((await screen.findByRole('alert')).textContent).toBe(
          'Could not include it: disk full',
        );
        expect(mocks.dispatch).not.toHaveBeenCalled();
        expect(screen.getByRole('dialog')).toBeTruthy();
        expect(
          (screen.getByRole('button', { name: 'Include when publishing' }) as HTMLButtonElement)
            .disabled,
        ).toBe(false);
      });
    });
  });

  describe('when no rule can bring the file back', () => {
    beforeEach(() => {
      mocks.notice = 'assets/notes.md';
      mocks.projectFiles = { paths: ['assets/notes.md'], dclIgnore: '' };
    });

    it('should explain it and offer only to close', () => {
      render(<UnpublishedAssetModal />);
      expect(screen.getByRole('button', { name: 'Close' })).toBeTruthy();
      expect(screen.queryByRole('button', { name: 'Include when publishing' })).toBeNull();
      expect(screen.queryByRole('button', { name: 'Move to assets folder' })).toBeNull();
    });
  });
});
