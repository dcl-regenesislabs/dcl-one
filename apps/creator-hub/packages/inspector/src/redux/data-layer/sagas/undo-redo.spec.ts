import { expectSaga } from 'redux-saga-test-plan';
import * as matchers from 'redux-saga-test-plan/matchers';
import type { IDataLayer } from '..';
import { getAssetCatalog, getDataLayerInterface } from '..';
import { notifySceneEdited } from '../../../lib/rpc/scene/scene-edit-notifier';
import { redoSaga, undoSaga } from './undo-redo';

vi.mock('../../../lib/rpc/scene/scene-edit-notifier', () => ({ notifySceneEdited: vi.fn() }));

const state = ({ canUndo = true, canRedo = true, autosaveEnabled = true } = {}) => ({
  app: { preferences: { autosaveEnabled } },
  dataLayer: { undoRedoState: { canUndo, canRedo } },
});

describe('undo/redo sagas', () => {
  const dataLayer = (type: string) =>
    ({
      undo: vi.fn().mockResolvedValue({ type }),
      redo: vi.fn().mockResolvedValue({ type }),
      getUndoRedoState: vi.fn().mockResolvedValue({ canUndo: true, canRedo: true }),
    }) as unknown as IDataLayer;

  describe('when the undone step changed files together with the scene', () => {
    it('should reload the asset catalog after an undo', () =>
      expectSaga(undoSaga)
        .withState(state())
        .provide([[matchers.call.fn(getDataLayerInterface), dataLayer('composite')]])
        .put(getAssetCatalog())
        .run());

    it('should reload the asset catalog after a redo', () =>
      expectSaga(redoSaga)
        .withState(state())
        .provide([[matchers.call.fn(getDataLayerInterface), dataLayer('composite')]])
        .put(getAssetCatalog())
        .run());
  });

  describe('when the undone step only changed the scene', () => {
    it('should not reload the asset catalog', () =>
      expectSaga(undoSaga)
        .withState(state())
        .provide([[matchers.call.fn(getDataLayerInterface), dataLayer('crdt')]])
        .not.put(getAssetCatalog())
        .run());
  });

  describe('when the save status hears about the step', () => {
    beforeEach(() => {
      vi.mocked(notifySceneEdited).mockClear();
    });

    const run = (saga: typeof undoSaga, options: Parameters<typeof state>[0]) =>
      expectSaga(saga)
        .withState(state(options))
        .provide([[matchers.call.fn(getDataLayerInterface), dataLayer('crdt')]])
        .run();

    it('should report an undo that changes the scene', async () => {
      await run(undoSaga, {});
      expect(notifySceneEdited).toHaveBeenCalledTimes(1);
    });

    it('should report a redo that changes the scene', async () => {
      await run(redoSaga, {});
      expect(notifySceneEdited).toHaveBeenCalledTimes(1);
    });

    it('should not report an undo with nothing to undo', async () => {
      await run(undoSaga, { canUndo: false });
      expect(notifySceneEdited).not.toHaveBeenCalled();
    });

    it('should not report a redo with nothing to redo', async () => {
      await run(redoSaga, { canRedo: false });
      expect(notifySceneEdited).not.toHaveBeenCalled();
    });

    it('should not report a step while autosave is off, since no write follows', async () => {
      await run(undoSaga, { autosaveEnabled: false });
      expect(notifySceneEdited).not.toHaveBeenCalled();
    });
  });
});
