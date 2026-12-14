import { useCallback } from 'react';

import type { WearableCategory } from '../../../lib/logic/wearables';
import { useSnackbar } from '../../../hooks/useSnackbar';
import { getAssetCatalog, getDataLayerInterface } from '../../../redux/data-layer';
import { selectAssetCatalog } from '../../../redux/app';
import { useAppDispatch, useAppSelector } from '../../../redux/hooks';
import { getSlotFileName } from './utils';

/**
 * Copies a scene model to the name a slot gives it (`jetpack_suit.glb` → `jetpack_suit_upper_body.glb`,
 * beside it), since explorers read a scene wearable's slot from its file name. The original file,
 * and any scene code that loads it, stay as they were. A copy made before is used again. Returns
 * the copy's path, or undefined when it could not be written (the reason is shown).
 */
export function useCopyToSlotName() {
  const dispatch = useAppDispatch();
  const files = useAppSelector(selectAssetCatalog);
  const { pushNotification } = useSnackbar();

  return useCallback(
    async (path: string, category: WearableCategory): Promise<string | undefined> => {
      const target = path.replace(/[^/]*$/, getSlotFileName(path, category));
      if (files?.assets.some($ => $.path === target)) return target;
      const dataLayer = getDataLayerInterface();
      if (!dataLayer) return undefined;
      try {
        await dataLayer.copyFile({ fromPath: path, toPath: target });
      } catch (error) {
        console.error(`Could not copy ${path} to ${target}`, error);
        void pushNotification('error', `Could not copy ${path} as a ${category} wearable`);
        return undefined;
      }
      dispatch(getAssetCatalog());
      return target;
    },
    [files, dispatch, pushNotification],
  );
}
