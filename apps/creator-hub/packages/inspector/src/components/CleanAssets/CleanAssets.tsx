import React, { useState, useCallback, useMemo, useRef, useEffect } from 'react';
import { IoClose } from 'react-icons/io5';
import { FiAlertTriangle } from 'react-icons/fi';
import { cx } from '../../lib/utils/cx';
import { useSnackbar } from '../../hooks/useSnackbar';
import { getStorage } from '../../lib/data-layer/client/storage';
import { removeAssetFiles, removeEmptiedFolders } from '../../lib/data-layer/remove-assets';
import { DEFAULT_UNDO_MAX_SIZE } from '../../lib/data-layer/host/utils/undo-redo-array';
import { setRemovedFiles } from '../../redux/clean-assets';
import { getAssetCatalog, getDataLayerInterface } from '../../redux/data-layer';
import { useAppDispatch } from '../../redux/hooks';
import { Loading } from '../Loading';
import { Modal } from '../Modal';
import { Button } from '../Button';
import CleanupIcon from '../Icons/Cleanup';
import { Alert, CheckboxField } from '../ui';
import { normalizeBytes } from '../ImportAsset/utils';
import type { Props } from './types';

import './CleanAssets.css';

/** The side note about files used by code, for the current selection and scan. */
export function getCodeNote(usedFileSelected: boolean, codeScanned: boolean): string {
  const selection = usedFileSelected
    ? 'At least one of the files you marked for deletion is used by your scene or its code.'
    : codeScanned
      ? 'Files that your code names are kept.'
      : '';
  const limits = codeScanned
    ? 'A file whose name the code builds while running (like "monster" + i + ".glb") or gets ' +
      'from a server still shows as unused, so check the list before removing.'
    : 'No scene code was read, so a file that only code uses may show as unused. Check the ' +
      'list before removing.';
  return [selection, limits].filter(Boolean).join(' ');
}

const CleanAssets: React.FC<Props> = ({
  isOpen,
  onClose,
  onScan,
  assets,
  codeScanned,
  isScanning,
  selectedAssets,
  onSelect,
  onSelectAll,
}) => {
  const dispatch = useAppDispatch();
  const [isRemoving, setIsRemoving] = useState(false);
  const [showConfirmation, setShowConfirmation] = useState(false);
  const { pushNotification } = useSnackbar();
  const selectAllRef = useRef<HTMLInputElement>(null);

  const unusedAssets = useMemo(() => assets.filter(a => a.unused).map(a => a.path), [assets]);
  const totalSize = useMemo(() => assets.reduce((sum, a) => sum + a.size, 0), [assets]);
  const selectedSize = useMemo(
    () => assets.reduce((sum, a) => (selectedAssets.has(a.path) ? sum + a.size : sum), 0),
    [assets, selectedAssets],
  );
  const usedFileSelected = useMemo(
    () => assets.some(asset => !asset.unused && selectedAssets.has(asset.path)),
    [assets, selectedAssets],
  );
  const reducedSize = useMemo(() => totalSize - selectedSize, [totalSize, selectedSize]);
  const allSelected = useMemo(
    () => assets.length > 0 && selectedAssets.size === assets.length,
    [assets.length, selectedAssets.size],
  );
  const onlyUnusedSelected = useMemo(
    () =>
      unusedAssets.length > 0 &&
      selectedAssets.size === unusedAssets.length &&
      unusedAssets.every(path => selectedAssets.has(path)),
    [unusedAssets, selectedAssets],
  );
  const isIndeterminate = useMemo(
    () => (selectedAssets.size > 0 && selectedAssets.size < assets.length) || onlyUnusedSelected,
    [assets.length, selectedAssets.size, onlyUnusedSelected],
  );

  const handleSelectAll = useCallback(() => {
    if (selectedAssets.size === 0) {
      // None selected → Select all
      onSelectAll(true);
    } else if (allSelected) {
      // All selected → Select only unused
      onSelectAll(false);
      unusedAssets.forEach(path => onSelect(path));
    } else if (onlyUnusedSelected) {
      // Only unused selected → Deselect all
      onSelectAll(false);
    } else {
      // Some other mix → Select all
      onSelectAll(true);
    }
  }, [selectedAssets.size, allSelected, onlyUnusedSelected, unusedAssets, onSelect, onSelectAll]);

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = isIndeterminate;
    }
  }, [isIndeterminate]);

  const handleRemoveSelected = useCallback(async () => {
    if (selectedAssets.size === 0) return;

    const dataLayer = getDataLayerInterface();
    if (!dataLayer) return;

    setIsRemoving(true);

    try {
      const filePaths = Array.from(selectedAssets.values());
      const filesBackup = await dataLayer.getFilesList({ paths: filePaths });
      const { removed, error, batched } = await removeAssetFiles(dataLayer, filePaths);
      const storage = getStorage();
      if (storage) await removeEmptiedFolders(storage, removed);
      const backups = filesBackup.files
        .filter(file => file.success && file.content && removed.includes(file.path))
        .map(file => ({ path: file.path, content: file.content }));
      if (removed.length) dispatch(setRemovedFiles(backups));

      if (!error) {
        const removedBytes = assets
          .filter(asset => removed.includes(asset.path))
          .reduce((total, asset) => total + asset.size, 0);
        const undoHint =
          batched && removedBytes < DEFAULT_UNDO_MAX_SIZE ? ' Press Ctrl+Z (Cmd+Z) to undo.' : '';
        pushNotification(
          'success',
          `${removed.length} ${removed.length === 1 ? 'file has' : 'files have'} been removed.${undoHint}`,
        );
        setShowConfirmation(false);
      } else if (removed.length) {
        console.error('Failed to remove some files:', error);
        const failed = filePaths.length - removed.length;
        pushNotification(
          'error',
          `${removed.length} ${removed.length === 1 ? 'file has' : 'files have'} been removed. ${failed} ${failed === 1 ? 'file' : 'files'} could not be removed.`,
        );
      } else {
        console.error('Failed to remove files:', error);
        pushNotification('error', 'Failed to remove files. Please try again.');
      }
    } catch (error) {
      console.error('Failed to read the files to remove:', error);
      pushNotification('error', 'Failed to remove files. Please try again.');
    } finally {
      dispatch(getAssetCatalog());
      onClose();
      setIsRemoving(false);
    }
  }, [assets, selectedAssets, onClose, pushNotification, dispatch]);

  const validateRemove = useCallback(() => {
    if (selectedAssets.size === 0) return;

    // Show remove confirmation modal if any selected asset is in use
    if (usedFileSelected) setShowConfirmation(true);
    else handleRemoveSelected();
  }, [selectedAssets, usedFileSelected, handleRemoveSelected]);

  return (
    <Modal
      isOpen={isOpen}
      onRequestClose={onClose}
      className="CleanAssetsModal"
    >
      <header className="CleanAssetsHeader">
        <h2>Remove Unused Assets</h2>
        <button
          className="CloseButton"
          onClick={onClose}
        >
          <IoClose size={24} />
        </button>
      </header>

      <div className="CleanAssets">
        <div className="LeftPanel">
          <p>
            This tool helps you clean up leftover files that are no longer in use by your scene.
          </p>
          <p>Some considerations:</p>
          <div className="considerations">
            <Alert
              severity="warning"
              role="note"
            >
              All unused files will be permanently deleted. Please back up your scene before
              removing any files.
            </Alert>
            <Alert
              severity="warning"
              role="note"
            >
              {getCodeNote(usedFileSelected, codeScanned)}
            </Alert>
          </div>
        </div>

        <div className="RightPanel">
          {isScanning || isRemoving ? (
            <div className="LoadingContainer">
              <div className="SpinnerContainer">
                <Loading dimmer={false} />
              </div>
              <p>{isScanning ? 'SCANNING SCENE ASSETS...' : 'REMOVING SELECTED ASSETS...'}</p>
            </div>
          ) : (
            <>
              <div className="stats">
                <CheckboxField
                  ref={selectAllRef}
                  type="checkbox"
                  checked={allSelected}
                  onChange={handleSelectAll}
                  className="checkbox"
                />
                <p className="FilesCounter">{assets.length} FILES</p>
                <p className="TotalSize">All assets: {normalizeBytes(totalSize)}</p>
                <p className="ReducedSize">
                  After deleting selected: {normalizeBytes(reducedSize)}
                </p>
              </div>

              <div className="FileList">
                {unusedAssets.length === 0 ? (
                  <p className="EmptyFiles">
                    No unused assets <br /> were found
                  </p>
                ) : (
                  assets.map(asset => (
                    <label
                      key={asset.path}
                      className={cx('FileItem', { selected: selectedAssets.has(asset.path) })}
                    >
                      <CheckboxField
                        type="checkbox"
                        checked={selectedAssets.has(asset.path)}
                        onChange={() => onSelect(asset.path)}
                        className="checkbox"
                      />
                      <span>{asset.path}</span>
                      {asset.unused && <CleanupIcon />}
                      {!asset.unused && selectedAssets.has(asset.path) && (
                        <span
                          className="InUse"
                          title={
                            asset.usedByCode
                              ? 'Your code uses this file'
                              : 'Your scene uses this file'
                          }
                        >
                          <FiAlertTriangle />
                        </span>
                      )}
                      <span className="size">{normalizeBytes(asset.size)}</span>
                    </label>
                  ))
                )}
              </div>

              <div className="footer">
                <Button
                  variant="ghost"
                  size="md"
                  onClick={onScan}
                  className="ScanButton"
                >
                  SCAN AGAIN
                </Button>
                <Button
                  variant="primary"
                  size="md"
                  onClick={validateRemove}
                  disabled={selectedAssets.size === 0}
                >
                  <CleanupIcon />
                  REMOVE SELECTED
                </Button>
              </div>
            </>
          )}
        </div>
      </div>
      {showConfirmation && (
        <Modal
          isOpen={showConfirmation}
          onRequestClose={() => setShowConfirmation(false)}
          className="ConfirmationModal"
        >
          <div className="content">
            <h2 className="title">Remove selected?</h2>
            <div className="warning">
              Some selected files might be in use. <br />
              Removing them from the scene could cause the scene to stop working.
            </div>
          </div>
          <div className="actions">
            <Button
              variant="primary"
              size="md"
              onClick={handleRemoveSelected}
            >
              Remove
            </Button>
            <Button
              variant="secondary"
              size="md"
              onClick={() => setShowConfirmation(false)}
            >
              Back
            </Button>
          </div>
        </Modal>
      )}
    </Modal>
  );
};

export default React.memo(CleanAssets);
