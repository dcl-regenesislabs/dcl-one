import { useCallback } from 'react';

import type { Project } from '/shared/types/projects';
import { t } from '/@/modules/store/translation/utils';
import { useWorkspace } from '/@/hooks/useWorkspace';

import { SnackbarAction, SnackbarAlert } from '../Alert';

export function SdkSkills({
  project,
  installed,
  onClose,
}: {
  project: Project;
  installed: boolean;
  onClose: () => void;
}) {
  const { updateSdkSkills } = useWorkspace();

  const handleClickAction = useCallback(() => {
    updateSdkSkills(project);
    onClose();
  }, [project, updateSdkSkills, onClose]);

  return (
    <SnackbarAlert
      severity="info"
      action={
        <SnackbarAction onClick={handleClickAction}>
          {installed
            ? t('snackbar.sdk_skills.outdated.action')
            : t('snackbar.sdk_skills.missing.action')}
        </SnackbarAction>
      }
      onClose={onClose}
    >
      {installed ? t('snackbar.sdk_skills.outdated.title') : t('snackbar.sdk_skills.missing.title')}
    </SnackbarAlert>
  );
}
