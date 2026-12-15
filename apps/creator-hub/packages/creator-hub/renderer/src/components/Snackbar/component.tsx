import { useCallback } from 'react';
import { Toast, ToastHost } from '/@/atoms/Toast';

import type { Notification } from '/@/modules/store/snackbar/types';
import { useSnackbar } from '/@/hooks/useSnackbar';
import { useEditor } from '/@/hooks/useEditor';
import { useExternalAgentAccess } from '/@/hooks/useExternalAgentAccess';
import { MissingScenes } from './MissingScenes';
import { Generic } from './Generic';
import { NewDependencyVersion } from './DependencyVersion';
import { SdkSkills } from './SdkSkills';
import { Deploy } from './Deploy';
import { ExternalAgentAccess } from './ExternalAgentAccess';
import { RealmServerStopped } from './RealmServerStopped';
import { BevyUnsupportedSdk } from './BevyUnsupportedSdk';

import styles from './component.module.css';

const DEFAULT_DURATION_IN_MS = 5_000;

export function SnackbarComponent() {
  const { notifications, close, dismiss, hold } = useSnackbar();
  const { isInstallingProject: isInstallingDependencies } = useEditor();
  // Mounted once for the whole app, like this component; its only output is a notice here.
  useExternalAgentAccess();

  const getComponent = useCallback((notification: Notification) => {
    switch (notification.type) {
      case 'generic':
        return (
          <Generic
            {...notification}
            onClose={close(notification.id)}
          />
        );
      case 'missing-scenes':
        return <MissingScenes onClose={close(notification.id)} />;
      case 'new-dependency-version':
        return <NewDependencyVersion onClose={close(notification.id)} />;
      case 'sdk-skills':
        return (
          <SdkSkills
            onClose={close(notification.id)}
            project={notification.project}
            installed={notification.installed}
          />
        );
      case 'deploy':
        return (
          <Deploy
            onClose={close(notification.id)}
            onHold={hold(notification.id)}
            path={notification.path}
          />
        );
      case 'external-agent-access':
        return <ExternalAgentAccess onClose={close(notification.id)} />;
      case 'bevy-unsupported-sdk':
        return (
          <BevyUnsupportedSdk
            onClose={close(notification.id)}
            path={notification.path}
          />
        );
      case 'realm-server-stopped':
        return (
          <RealmServerStopped
            onClose={close(notification.id)}
            path={notification.path}
          />
        );
      default:
        return null;
    }
  }, []);

  const getDuration = useCallback(({ duration }: Notification) => {
    if (duration === 0) return null;
    return duration || DEFAULT_DURATION_IN_MS;
  }, []);

  return (
    <>
      {isInstallingDependencies && (
        <div
          className={styles.backdrop}
          data-testid="install-backdrop"
          aria-hidden="true"
        />
      )}
      <ToastHost className={`Snackbar ${styles.stack}`}>
        {notifications.map((notification, idx) => {
          const duration = getDuration(notification);

          return (
            <div
              className={styles.slot}
              key={notification.id}
            >
              <Toast
                role="presentation"
                duration={duration}
                // The time stops while the window is not active, and a stop that ends gives half of the
                // duration again.
                holdOnWindowBlur
                resumeDuration={duration === null ? undefined : duration / 2}
                onClose={dismiss(notification.id, idx)}
              >
                {getComponent(notification)}
              </Toast>
            </div>
          );
        })}
      </ToastHost>
    </>
  );
}
