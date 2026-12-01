import React, { useCallback, useEffect, useState } from 'react';
import { BiCheckbox, BiCheckboxChecked } from 'react-icons/bi';
import {
  EditorMove,
  EditorRotate,
  EditorScale,
  EditorSnap,
  EditorTranslation,
  GeneralDownArrow,
} from '@dcl/one-ui';
import { cx } from '../../../lib/utils/cx';

import { withSdk } from '../../../hoc/withSdk';
import { useComponentValue } from '../../../hooks/sdk/useComponentValue';
import { useSelectedEntity } from '../../../hooks/sdk/useSelectedEntity';
import { useOutsideClick } from '../../../hooks/useOutsideClick';
import { useSnapToggle } from '../../../hooks/editor/useSnap';
import { useGizmoAlignment } from '../../../hooks/editor/useGizmoAlignment';
import { useScenePreview } from '../../../hooks/useScenePreview';
import { ROOT } from '../../../lib/sdk/tree';
import { GizmoType } from '../../../lib/utils/gizmo';
import { ToolButton, ToolGroup } from '../ToolButton';
import { Snap } from '../Gizmos/Snap';

import '../Gizmos/Gizmos.css';
import styles from './BevyGizmos.module.css';

/**
 * The gizmo tools and Snap of the Bevy viewport toolbar. A tool can be picked with
 * nothing selected; the Babylon toolbar keeps `Gizmos`.
 */
export const BevyGizmos = withSdk(({ sdk }) => {
  const [showPanel, setShowPanel] = useState(false);
  const { isEnabled, toggle } = useSnapToggle();

  const handleClosePanel = useCallback(() => setShowPanel(false), []);
  const handleTogglePanel = useCallback(() => setShowPanel(!showPanel), [showPanel]);

  const entity = useSelectedEntity();

  const spawnPointManager = sdk.renderer.spawnPoints;
  const [isSpawnAreaSelected, setIsSpawnAreaSelected] = useState(
    () => spawnPointManager.getSelectedIndex() !== null,
  );

  useEffect(() => {
    const unsubscribe = spawnPointManager.onSelectionChange(({ index }) => {
      setIsSpawnAreaSelected(index !== null);
    });
    return () => unsubscribe();
  }, [spawnPointManager]);

  const [selection, setSelection] = useComponentValue(entity || ROOT, sdk.components.Selection);

  // With nothing selected the tool still changes: it is remembered and applied to
  // the next entity the user selects.
  const [preferredGizmo, setPreferredGizmo] = useState(() => sdk.operations.getPreferredGizmo());
  const activeGizmo = entity ? selection?.gizmo : preferredGizmo;
  useEffect(() => {
    if (!entity || selection?.gizmo === undefined) return;
    sdk.operations.setPreferredGizmo(selection.gizmo);
    setPreferredGizmo(selection.gizmo);
  }, [entity, selection?.gizmo, sdk]);

  const chooseGizmo = useCallback(
    (gizmo: GizmoType) => {
      const next = gizmo !== GizmoType.FREE && activeGizmo === gizmo ? GizmoType.FREE : gizmo;
      if (entity) {
        setSelection({ gizmo: next });
      } else {
        sdk.operations.setPreferredGizmo(next);
        setPreferredGizmo(next);
      }
    },
    [activeGizmo, entity, setSelection, sdk],
  );
  const handleFreeGizmo = useCallback(() => chooseGizmo(GizmoType.FREE), [chooseGizmo]);
  const handlePositionGizmo = useCallback(() => chooseGizmo(GizmoType.POSITION), [chooseGizmo]);
  const handleRotationGizmo = useCallback(() => chooseGizmo(GizmoType.ROTATION), [chooseGizmo]);
  const handleScaleGizmo = useCallback(() => chooseGizmo(GizmoType.SCALE), [chooseGizmo]);

  const { isGizmoWorldAligned, setGizmoWorldAligned } = useGizmoAlignment();

  // While the preview runs, viewport clicks go to the scene and the gizmos are off
  // (`Renderer/PreviewStatus`), so the tools can't be picked until Pause or Stop.
  const previewRunning = useScenePreview() === 'running';
  const disableGizmos = isSpawnAreaSelected || previewRunning;

  const WorldAlignmentIcon = isGizmoWorldAligned ? BiCheckboxChecked : BiCheckbox;

  const ref = useOutsideClick(handleClosePanel);

  useEffect(() => {
    setShowPanel(false);
  }, [selection]);

  return (
    <div
      className={cx('Gizmos', styles.root)}
      ref={ref}
    >
      <ToolGroup>
        <ToolButton
          label="Free movement tool"
          aria-pressed={activeGizmo === GizmoType.FREE && !isSpawnAreaSelected}
          disabled={disableGizmos}
          onClick={handleFreeGizmo}
        >
          <EditorMove size={24} />
        </ToolButton>
        <ToolButton
          label="Translation tool"
          aria-pressed={activeGizmo === GizmoType.POSITION || isSpawnAreaSelected}
          disabled={disableGizmos}
          onClick={handlePositionGizmo}
        >
          <EditorTranslation size={24} />
        </ToolButton>
        <ToolButton
          label="Rotation tool"
          aria-pressed={activeGizmo === GizmoType.ROTATION && !isSpawnAreaSelected}
          disabled={disableGizmos}
          onClick={handleRotationGizmo}
        >
          <EditorRotate size={24} />
        </ToolButton>
        <ToolButton
          label="Scaling tool"
          aria-pressed={activeGizmo === GizmoType.SCALE && !isSpawnAreaSelected}
          disabled={disableGizmos}
          onClick={handleScaleGizmo}
        >
          <EditorScale size={24} />
        </ToolButton>
      </ToolGroup>
      <div className={styles.snapControl}>
        <ToolGroup className={cx(styles.snap, { [styles.enabled]: isEnabled })}>
          <ToolButton
            label="Snap to grid"
            aria-pressed={isEnabled}
            onClick={toggle}
          >
            <EditorSnap size={24} />
          </ToolButton>
          <ToolButton
            className={styles.chevron}
            label="Snap increments"
            aria-haspopup="dialog"
            aria-expanded={showPanel}
            hideHint={showPanel}
            onClick={handleTogglePanel}
          >
            <GeneralDownArrow size={14} />
          </ToolButton>
        </ToolGroup>
        <div className={cx('panel', { visible: showPanel })}>
          <div className="snaps">
            <Snap gizmo={GizmoType.POSITION} />
            <Snap gizmo={GizmoType.ROTATION} />
            <Snap gizmo={GizmoType.SCALE} />
          </div>
          <div className="title">
            <label>Align to world</label>
            <WorldAlignmentIcon
              className="icon"
              onClick={() => setGizmoWorldAligned(!isGizmoWorldAligned)}
            />
          </div>
        </div>
      </div>
    </div>
  );
});

export default React.memo(BevyGizmos);
