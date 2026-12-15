import React, { useEffect } from 'react';

import { Warning } from '../Warning';
import { useAppDispatch, useAppSelector } from '../../../redux/hooks';
import {
  ErrorType,
  clearError,
  isConnectionError,
  selectDataLayerError,
  selectDataLayerErrorCount,
} from '../../../redux/data-layer';

const mapError = {
  [ErrorType.Disconnected]: 'Socket disconnected. Please refresh the page',
  [ErrorType.Reconnecting]: 'Disconnected. Trying to reconnect...',
  [ErrorType.Save]: 'Failed to save. Please try again.',
  [ErrorType.GetPreferences]: 'Failed to get inspector settings.',
  [ErrorType.SetPreferences]: 'Failed to save inspector settings.',
  [ErrorType.GetAssetCatalog]: 'Failed to get assets.',
  [ErrorType.Undo]: 'Undo failed.',
  [ErrorType.Redo]: 'Redo failed.',
  [ErrorType.ImportAsset]: 'Failed to import new asset.',
  [ErrorType.RemoveAsset]: 'Failed to remove asset.',
  [ErrorType.PartialRemoveAsset]: 'Some assets could not be removed.',
  [ErrorType.SaveThumbnail]: 'Failed to save thumbnail.',
  [ErrorType.GetThumbnails]: 'Failed to get thumbnails.',
  [ErrorType.CreateCustomAsset]: 'Failed to create custom item.',
  [ErrorType.DeleteCustomAsset]: 'Failed to delete custom item.',
  [ErrorType.RenameCustomAsset]: 'Failed to rename custom item.',
};

export const OPERATION_ERROR_VISIBLE_MS = 6000;

const SocketConnection: React.FC = () => {
  const dispatch = useAppDispatch();
  const error = useAppSelector(selectDataLayerError);
  const errorCount = useAppSelector(selectDataLayerErrorCount);

  useEffect(() => {
    if (!error || isConnectionError(error)) return;
    const timeout = setTimeout(() => dispatch(clearError({ error })), OPERATION_ERROR_VISIBLE_MS);
    return () => clearTimeout(timeout);
  }, [error, errorCount, dispatch]);

  if (!error) return null;
  return (
    <Warning
      severity={error === ErrorType.Reconnecting ? 'warning' : 'error'}
      title={mapError[error]}
    />
  );
};

export default React.memo(SocketConnection);
