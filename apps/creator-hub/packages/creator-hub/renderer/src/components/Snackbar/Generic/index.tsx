import Spinner from '/@/atoms/Spinner';

import { type GenericNotification } from '/@/modules/store/snackbar/types';

import { SnackbarAlert } from '../Alert';

import styles from './Generic.module.css';

type Props = GenericNotification & { onClose?: () => void };

export function Generic({ severity, message, description, onClose }: Props) {
  const props =
    severity === 'loading'
      ? {
          icon: (
            <Spinner
              ring="wide"
              role="progressbar"
              size={24}
              color="primary"
            />
          ),
        }
      : // Each notice takes the tone of its severity: its border, mark and wash.
        { severity };
  // Carries the severity so a test can assert an error was surfaced, not merely some
  // notification. The snackbar layer around it is presentational and would break on a
  // style refactor.
  const testId = `snackbar-generic-${severity}`;

  if (description) {
    return (
      <SnackbarAlert
        {...props}
        className={styles.detailed}
        data-testid={testId}
        title={message}
        onClose={onClose}
      >
        <pre className={styles.description}>{description}</pre>
      </SnackbarAlert>
    );
  }

  return (
    <SnackbarAlert
      {...props}
      data-testid={testId}
      onClose={onClose}
    >
      {message}
    </SnackbarAlert>
  );
}
