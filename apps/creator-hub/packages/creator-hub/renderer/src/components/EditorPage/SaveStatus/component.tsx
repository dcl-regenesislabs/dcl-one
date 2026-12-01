import { Tooltip } from '@dcl/one-ui';

import { t } from '/@/modules/store/translation/utils';
import type { SceneSaveStatus } from '/@/hooks/useSceneSaveStatus';

import syncIcon from './sync.svg';
import savedIcon from './saved.svg';
import styles from './SaveStatus.module.css';

type Props = { status: SceneSaveStatus };

/**
 * Figma "title-bar-save-status": not clickable; the icon stays put between saving and saved.
 * Idle shows nothing, so the tick appears only after a write landed.
 */
export function SaveStatus({ status }: Props) {
  return (
    <div
      className={styles.root}
      role="status"
      data-testid="editor-save-status"
    >
      {status === 'idle' ? null : status === 'saving' ? (
        <span className={styles.tag}>
          <img
            className={styles.spinner}
            src={syncIcon}
            alt=""
          />
          {t('editor.header.save_status.saving')}
        </span>
      ) : (
        <Tooltip
          label={t('editor.header.save_status.saved')}
          side="bottom"
          enterDelay={0}
          portal
        >
          <span
            className={styles.tag}
            tabIndex={0}
            aria-label={t('editor.header.save_status.saved')}
          >
            <img
              src={savedIcon}
              alt=""
            />
          </span>
        </Tooltip>
      )}
    </div>
  );
}
