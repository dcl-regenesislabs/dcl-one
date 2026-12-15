import { useCallback, useEffect, useState } from 'react';

import { t } from '/@/modules/store/translation/utils';
import { useWorkspace } from '/@/hooks/useWorkspace';

import { SnackbarAction, SnackbarAlert } from '../Alert';
import { MissingProjects } from '../../Modals/MissingProjects';

export function MissingScenes({ onClose }: { onClose: () => void }) {
  const [open, setOpen] = useState(false);
  const { unlistProjects, missing } = useWorkspace();

  useEffect(() => {
    if (missing.length === 0) onClose();
  }, [missing]);

  const handleModal = useCallback(
    (value: boolean) => () => {
      setOpen(value);
    },
    [],
  );

  const handleDiscardAll = useCallback(() => {
    unlistProjects(missing);
  }, []);

  const renderActions = () => (
    <>
      <SnackbarAction onClick={handleDiscardAll}>
        {t('snackbar.missing_projects.actions.discard_all')}
      </SnackbarAction>
      <SnackbarAction
        primary
        onClick={handleModal(true)}
      >
        {t('snackbar.missing_projects.actions.view')}
      </SnackbarAction>
    </>
  );

  return (
    <>
      <SnackbarAlert
        severity="error"
        action={renderActions()}
      >
        {t('snackbar.missing_projects.title', { scenes: missing.length })}
      </SnackbarAlert>
      <MissingProjects
        open={open}
        onClose={handleModal(false)}
      />
    </>
  );
}
