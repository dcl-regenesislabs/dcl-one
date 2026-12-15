import type { Project } from '/shared/types/projects';

export type Severity = 'success' | 'info' | 'warning' | 'error' | 'loading';
export type NotificationId = string;
export type CustomNotificationType =
  | { type: 'missing-scenes' }
  | { type: 'new-dependency-version'; project: Project }
  // `installed`: the scene has the skills and they are outdated, else it has none.
  | { type: 'sdk-skills'; project: Project; installed: boolean }
  // `running`: the deploy has not ended, and the notice is the way back to its progress and cancel.
  | { type: 'deploy'; path: string; running?: boolean }
  // The editor realm's Multiplayer Server kept stopping and main gave up restarting it.
  | { type: 'realm-server-stopped'; path: string }
  // The scene opened in Babylon because its SDK predates the Bevy editor.
  | { type: 'bevy-unsupported-sdk'; path: string }
  | { type: 'external-agent-access' };

export type Opts = {
  requestId?: string;
  duration?: number;
};

type CommonNotificationProps<T extends { type: string }> = {
  id: NotificationId;
} & T &
  Opts;

export type CustomNotification = CommonNotificationProps<CustomNotificationType>;
export type GenericNotification = CommonNotificationProps<{ type: 'generic' }> & {
  severity: Severity;
  message: string;
  description?: string;
  /** The path of the scene the notice is about: it closes with that scene. */
  scene?: string;
};

export type Notification = CustomNotification | GenericNotification;
