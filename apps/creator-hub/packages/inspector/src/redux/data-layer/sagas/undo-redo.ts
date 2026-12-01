import { call, put, select, takeEvery } from 'redux-saga/effects';

import type { IDataLayer } from '..';
import {
  ErrorType,
  error,
  getAssetCatalog,
  getDataLayerInterface,
  updateUndoRedoState,
  connected,
  undo,
  redo,
  refreshUndoRedoState,
  selectCanRedo,
  selectCanUndo,
} from '..';
import type { UndoRedoResponse } from '../../../lib/data-layer/remote-data-layer';
import { selectInspectorPreferences, updateCanSave } from '../../app';
import { notifySceneEdited } from '../../../lib/rpc/scene/scene-edit-notifier';

const changesFiles = ({ type }: UndoRedoResponse) => type === 'file' || type === 'composite';

/**
 * Tells the host an undo or redo is about to change the scene, so its title bar shows
 * "Saving..." until the write lands. Nothing to undo changes nothing, and with autosave
 * off (Babylon) no write follows.
 */
function* notifyHistoryEdit(canApply: boolean): Generator<any, void, any> {
  const preferences = yield select(selectInspectorPreferences);
  if (canApply && preferences?.autosaveEnabled !== false) yield call(notifySceneEdited);
}

function* updateUndoRedoAvailability(): Generator<any, void, any> {
  const dataLayer: IDataLayer = yield call(getDataLayerInterface);
  if (!dataLayer) return;

  try {
    const state: any = yield call(dataLayer.getUndoRedoState, {});
    if (state) {
      yield put(
        updateUndoRedoState({
          canUndo: state.canUndo,
          canRedo: state.canRedo,
        }),
      );
    }
  } catch (error) {
    console.warn('Could not get undo/redo state:', error);
  }
}

export function* undoSaga(): Generator<any, void, any> {
  const dataLayer: IDataLayer = yield call(getDataLayerInterface);
  if (!dataLayer) return;
  try {
    yield call(notifyHistoryEdit, yield select(selectCanUndo));
    const response: UndoRedoResponse = yield call(dataLayer.undo, {});

    if (changesFiles(response)) {
      yield put(getAssetCatalog());
    }

    yield put(updateCanSave({ dirty: true }));

    yield call(updateUndoRedoAvailability);
  } catch (e) {
    yield put(error({ error: ErrorType.Undo }));
  }
}

export function* redoSaga(): Generator<any, void, any> {
  const dataLayer: IDataLayer = yield call(getDataLayerInterface);
  if (!dataLayer) return;
  try {
    yield call(notifyHistoryEdit, yield select(selectCanRedo));
    const response: UndoRedoResponse = yield call(dataLayer.redo, {});

    if (changesFiles(response)) {
      yield put(getAssetCatalog());
    }

    yield put(updateCanSave({ dirty: true }));

    yield call(updateUndoRedoAvailability);
  } catch (e) {
    yield put(error({ error: ErrorType.Redo }));
  }
}

export function* initializeUndoRedoStateSaga(): Generator<any, void, any> {
  yield call(updateUndoRedoAvailability);
}

export function* undoRedoSaga(): Generator<any, void, any> {
  yield takeEvery(undo.type, undoSaga);
  yield takeEvery(redo.type, redoSaga);
  yield takeEvery(connected.type, initializeUndoRedoStateSaga);
  yield takeEvery(refreshUndoRedoState.type, updateUndoRedoAvailability);
}
