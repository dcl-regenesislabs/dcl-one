import type { Entity } from '@dcl/ecs';
import type { FlattenedTrack, Participant } from './VideoControl/api';
import type { ASK } from './cast';
import type { SceneAdmin } from './ModerationControl';

// Tab enum for type safety
export enum TabType {
  NONE = 'None',
  VIDEO_CONTROL = 'VideoControl',
  SMART_ITEMS_CONTROL = 'SmartItemsControl',
  TEXT_ANNOUNCEMENT_CONTROL = 'TextAnnouncementControl',
  MODERATION_CONTROL = 'ModerationControl',
}

export type SelectedSmartItem = { visible: boolean; selectedAction: string };

export type State = {
  adminToolkitUiEntity: Entity;
  panelOpen: boolean;
  activeTab: TabType;
  videoControl: {
    selectedVideoPlayer: number | undefined;
    selectedTab: 'video-url' | 'live' | 'dcl-cast' | undefined;
    /** The confirmation that is open. */
    ask: keyof typeof ASK | undefined;
    /** The stream key that is in clear until `until` (ms), bound to its exact value. */
    keyShown: { key: string; until: number } | undefined;
    /** The URL field holds text that this admin typed and did not send. */
    urlEdited: boolean;
    /** @deprecated Not set. Kept so older scene-side `AdminPanel.tsx` copies still typecheck. */
    dclCast?: { streamingKey?: string };
    participants: Participant[];
    showcase: {
      show: boolean;
      /** Kept synced with `selectedTrack(engine)` for scene-side panels that read it from `state`. */
      activeTrackSid?: string;
      onSelectTrack: ((track: FlattenedTrack) => void) | undefined;
      onSetDefault: (() => void) | undefined;
      onClose: (() => void) | undefined;
    };
    sharePresentation: {
      show: boolean;
      onClose: (() => void) | undefined;
    };
  };
  smartItemsControl: {
    selectedSmartItem: number | undefined;
    smartItems: Map<Entity, SelectedSmartItem>;
  };
  textAnnouncementControl: {
    entity: Entity | undefined;
    text: string | undefined;
    messageRateTracker: Map<string, number>;
    announcements: {
      entity: Entity;
      timestamp: number;
    }[];
    maxAnnouncements: number;
  };
  moderationControl: {
    showModalAdminList: boolean;
    adminToRemove: SceneAdmin | undefined;
    showModalBanList: boolean;
    unbanMessage: string | undefined;
  };
};
