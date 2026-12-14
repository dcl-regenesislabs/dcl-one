import { useCallback } from 'react';
import { NotificationImportantIcon, CloseIcon } from '/@/atoms/icons-material';
import Button from '/@/atoms/Button';
import IconButton from '/@/atoms/IconButton';

import { t } from '/@/modules/store/translation/utils';
import { useEditor } from '/@/hooks/useEditor';
import { useWorkspace } from '/@/hooks/useWorkspace';

import { SnackbarAlert } from '../Alert';

// The scene opened in Babylon because its SDK predates the Bevy editor. Update installs a newer
// SDK; the editor then reads the new version and reloads into Bevy, which removes this notice.
// It stays open meanwhile, so a failed install can be tried again.
export function BevyUnsupportedSdk({ path, onClose }: { path: string; onClose: () => void }) {
  const { project, isInstallingProject } = useEditor();
  const { updateSdk } = useWorkspace();
  const openProject = project?.path === path ? project : undefined;

  const handleUpdate = useCallback(() => {
    if (openProject) updateSdk(openProject);
  }, [openProject, updateSdk]);

  return (
    <SnackbarAlert
      icon={<NotificationImportantIcon tone="secondary" />}
      severity="info"
      data-testid="snackbar-bevy-unsupported-sdk"
      action={
        <>
          <Button
            variant="text"
            onClick={handleUpdate}
            disabled={!openProject || isInstallingProject}
          >
            {t('editor.loading.failed.update_deps')}
          </Button>
          <IconButton
            aria-label={t('modal.close')}
            onClick={onClose}
          >
            <CloseIcon tone="secondary" />
          </IconButton>
        </>
      }
    >
      {t('editor.bevy_unsupported_sdk')}
    </SnackbarAlert>
  );
}
