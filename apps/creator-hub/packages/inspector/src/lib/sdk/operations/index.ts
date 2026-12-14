import type { IEngine } from '@dcl/ecs';

import { selectInspectorPreferences, updateCanSave } from '../../../redux/app';
import { store } from '../../../redux/store';
import { refreshUndoRedoState } from '../../../redux/data-layer';
import { notifySceneEdited } from '../../rpc/scene/scene-edit-notifier';
import removeEntity from './remove-entity';
import updateValue from './update-value';
import addChild from './add-child';
import updateSelectedEntity, {
  getPreferredGizmo,
  setPreferredGizmo,
} from './update-selected-entity';
import setParent from './set-parent';
import { reorder } from './reorder';
import removeSelectedEntities from './remove-selected-entities';
import getSelectedEntities from './get-selected-entities';
import addAsset from './add-asset';
import addComponent from './add-component';
import removeComponent from './remove-component';
import resetComponent, { resetScript } from './reset-component';
import duplicateEntity from './duplicate-entity';
import setGround from './set-ground';
import lock from './lock';
import hide from './hide';
import createCustomAsset from './create-custom-asset';
import setQuickItemSource from './quick-item';

export interface Dispatch {
  dirty?: boolean;
}

export function createOperations(engine: IEngine) {
  return {
    removeEntity: removeEntity(engine),
    updateValue: updateValue(engine),
    addChild: addChild(engine),
    addAsset: addAsset(engine),
    setParent: setParent(engine),
    reorder: reorder(engine),
    addComponent: addComponent(engine),
    removeComponent: removeComponent(engine),
    resetComponent: resetComponent(engine),
    resetScript: resetScript(engine),
    updateSelectedEntity: updateSelectedEntity(engine),
    getPreferredGizmo: getPreferredGizmo(engine),
    setPreferredGizmo: setPreferredGizmo(engine),
    removeSelectedEntities: removeSelectedEntities(engine),
    duplicateEntity: duplicateEntity(engine),
    createCustomAsset: createCustomAsset(engine),
    dispatch: async ({ dirty = true }: Dispatch = {}) => {
      store.dispatch(updateCanSave({ dirty }));
      // With autosave off (Babylon) no write follows the edit, so the host shows no "Saving...".
      if (dirty && selectInspectorPreferences(store.getState())?.autosaveEnabled !== false) {
        notifySceneEdited();
      }
      await engine.update(1);
      store.dispatch(refreshUndoRedoState());
    },
    getSelectedEntities: getSelectedEntities(engine),
    setGround: setGround(engine),
    lock: lock(engine),
    hide: hide(engine),
    setQuickItemSource: setQuickItemSource(engine),
  };
}

export type Operations = ReturnType<typeof createOperations>;
