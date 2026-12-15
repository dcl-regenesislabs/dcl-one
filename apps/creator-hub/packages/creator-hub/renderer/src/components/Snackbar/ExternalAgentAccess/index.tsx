import { useCallback } from 'react';

import { t } from '/@/modules/store/translation/utils';
import { useSettings } from '/@/hooks/useSettings';

import { SnackbarAction, SnackbarAlert } from '../Alert';

// An AI agent outside the Hub asked for access to the open scene. It stays up until the
// creator answers; only "Allow" turns access on.
export function ExternalAgentAccess({ onClose }: { onClose: () => void }) {
  const { settings, updateAppSettings } = useSettings();

  const handleAllow = useCallback(() => {
    updateAppSettings({ ...settings, exposeMcpServer: true });
    onClose();
  }, [settings, updateAppSettings, onClose]);

  return (
    <SnackbarAlert
      severity="warning"
      action={
        <>
          <SnackbarAction onClick={onClose}>
            {t('snackbar.external_agent_access.actions.deny')}
          </SnackbarAction>
          <SnackbarAction
            primary
            onClick={handleAllow}
          >
            {t('snackbar.external_agent_access.actions.allow')}
          </SnackbarAction>
        </>
      }
    >
      {t('snackbar.external_agent_access.title')}
    </SnackbarAlert>
  );
}
