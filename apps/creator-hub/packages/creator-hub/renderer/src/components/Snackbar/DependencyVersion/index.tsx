import { useCallback } from 'react';

import { t } from '/@/modules/store/translation/utils';
import { useEditor } from '/@/hooks/useEditor';
import { useWorkspace } from '/@/hooks/useWorkspace';

import { SnackbarAction, SnackbarAlert } from '../Alert';

export function NewDependencyVersion({ onClose }: { onClose: () => void }) {
  const { project, isInstallingProject } = useEditor();
  const { updatePackages } = useWorkspace();

  const handleClickUpdate = useCallback(() => {
    if (isInstallingProject) return;
    if (project) {
      updatePackages(project);
    }
    onClose();
  }, [project, isInstallingProject]);

  return (
    <SnackbarAlert
      severity="info"
      action={
        <SnackbarAction
          onClick={handleClickUpdate}
          disabled={isInstallingProject}
        >
          {t('snackbar.new_dependency_version.actions.update')}
        </SnackbarAction>
      }
      onClose={onClose}
    >
      {t('snackbar.new_dependency_version.title')}
    </SnackbarAlert>
  );
}
