import React, { useCallback, useEffect, useMemo, useState } from 'react';

import { DIRECTORY, getParentPath } from '../../lib/data-layer/host/fs-utils';
import { getPublishRulesWith } from '../../lib/logic/project-files';
import { getSceneClient } from '../../lib/rpc/scene';
import { getAssetCatalog } from '../../redux/data-layer';
import {
  selectIsUnpublished,
  selectProjectFiles,
  selectThumbnails,
  updatePublishRules,
} from '../../redux/app';
import { useAppDispatch, useAppSelector } from '../../redux/hooks';
import { getUnpublishedAssetNotice, setUnpublishedAssetNotice } from '../../redux/ui';
import { Button } from '../Button';
import { Modal } from '../Modal';
import { generateAssetTree } from '../ProjectAssetExplorer/tree';
import { useAssetOperations } from '../ProjectAssetExplorer/useAssetOperations';
import { buildAssetTree } from '../ProjectAssetExplorer/utils';

import styles from './UnpublishedAssetModal.module.css';

const NO_VIRTUAL_FOLDERS: string[] = [];

/** Where "Move to assets" puts `path`: the same folders, inside `assets/`. */
export function getAssetsDestination(path: string): string {
  return [DIRECTORY.ASSETS, getParentPath(path)].filter(Boolean).join('/');
}

/**
 * Shown when a file that `.dclignore` leaves out of the published scene is put in the scene (on
 * the canvas or in a component field). It works in the editor and would be missing once
 * published. It offers to move a file outside `assets/` there (which updates the scene's
 * references) when that publishes it, and otherwise to bring it back by editing `.dclignore`,
 * when a rule can.
 */
function UnpublishedAssetModal() {
  const dispatch = useAppDispatch();
  const path = useAppSelector(getUnpublishedAssetNotice);
  const projectFiles = useAppSelector(selectProjectFiles);
  const isUnpublished = useAppSelector(selectIsUnpublished);
  const thumbnails = useAppSelector(selectThumbnails);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tree = useMemo(
    () => generateAssetTree(buildAssetTree(projectFiles?.paths ?? []).children, new Set()).tree,
    [projectFiles],
  );
  const { transferMany } = useAssetOperations({
    tree,
    thumbnails,
    virtualFolders: NO_VIRTUAL_FOLDERS,
  });

  const close = useCallback(() => dispatch(setUnpublishedAssetNotice({ path: null })), [dispatch]);
  useEffect(() => setError(null), [path]);

  const insideAssets = !!path && path.startsWith(`${DIRECTORY.ASSETS}/`);
  const destination = path ? getAssetsDestination(path) : '';
  // Moving helps only when the file is published in its new place: a pattern such as `*.fbx`
  // leaves it out wherever it is.
  const canMove =
    !!path && !insideAssets && !isUnpublished(`${destination}/${path.split('/').pop()}`);
  // The `.dclignore` that brings the file back where it is, when a rule can and there is a host
  // to save it.
  const rulesToInclude = useMemo(() => {
    if (!path || canMove || !getSceneClient() || projectFiles === undefined) return null;
    return getPublishRulesWith(projectFiles.dclIgnore, path, true);
  }, [path, canMove, projectFiles]);

  // A failed action keeps the modal open with the reason, so it never reads as done.
  const handleMove = useCallback(async () => {
    if (!path) return;
    setBusy(true);
    setError(null);
    const moved = await transferMany([path], { targetFolder: destination, move: true }).catch(
      () => [],
    );
    setBusy(false);
    if (moved.length) close();
    else setError(`Could not move it to ${destination}/.`);
  }, [path, destination, transferMany, close]);

  const handleInclude = useCallback(async () => {
    const client = getSceneClient();
    if (rulesToInclude === null || !client) return;
    setBusy(true);
    setError(null);
    try {
      await client.savePublishRules(rulesToInclude);
    } catch (reason) {
      setBusy(false);
      setError(`Could not include it: ${(reason as Error).message}`);
      return;
    }
    dispatch(updatePublishRules(rulesToInclude));
    dispatch(getAssetCatalog());
    setBusy(false);
    close();
  }, [rulesToInclude, dispatch, close]);

  if (!path) return null;

  return (
    <Modal
      isOpen
      onRequestClose={busy ? undefined : close}
      className={styles.modal}
      aria={{ labelledby: 'unpublished-asset-title', describedby: 'unpublished-asset-body' }}
    >
      <h2 id="unpublished-asset-title">This asset won't be published</h2>
      <div id="unpublished-asset-body">
        <p>
          <code>{path}</code> won't be part of your scene when you publish it. It shows here in the
          editor, but players won't see it.
        </p>
        <p>
          Your scene's <code>.dclignore</code> file leaves it out.{' '}
          {canMove ? (
            <>
              Move it to <code>{destination}/</code> to publish it with the scene; everything in the
              scene that uses it will point to the new place.
            </>
          ) : rulesToInclude !== null ? (
            'Include it to publish it with the scene.'
          ) : (
            'To publish it, remove the line of that file that covers it.'
          )}
        </p>
        {error !== null && (
          <p
            role="alert"
            className={styles.error}
          >
            {error}
          </p>
        )}
      </div>
      <div className={styles.buttons}>
        <Button
          variant="secondary"
          size="lg"
          onClick={close}
          disabled={busy}
        >
          {canMove || rulesToInclude !== null ? 'Keep it out' : 'Close'}
        </Button>
        {canMove && (
          <Button
            variant="primary"
            size="lg"
            onClick={handleMove}
            disabled={busy}
          >
            {busy ? 'Moving…' : 'Move to assets folder'}
          </Button>
        )}
        {rulesToInclude !== null && (
          <Button
            variant="primary"
            size="lg"
            onClick={handleInclude}
            disabled={busy}
          >
            {busy ? 'Including…' : 'Include when publishing'}
          </Button>
        )}
      </div>
    </Modal>
  );
}

export default React.memo(UnpublishedAssetModal);
