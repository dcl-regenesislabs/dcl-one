/**
 * Admin Message Bus
 *
 * Secures admin-controlled components (VideoPlayer, TextAnnouncements) against
 * unauthorized CRDT overwrites by moving admin state changes to a separate
 * communication channel.
 *
 * Architecture:
 *
 *   1. CRDT sync for VideoPlayer is DISABLED on admin-controlled entities by
 *      removing it from SyncComponents. This prevents attacker CRDT writes
 *      from propagating through the normal sync transport.
 *
 *   2. Admin commands flow via the TEXT comms channel (MessageBus), which is a
 *      separate transport from the binary CRDT channel. All participants
 *      receive admin commands through this channel and validate the sender's
 *      wallet address against the scene admin list before applying.
 *
 *   3. On load, each client seeds authoritative state from
 *      VideoScreen.defaultURL (deploy-time value, not writable via CRDT).
 *      A per-frame revert system enforces this state against any raw CRDT
 *      writes injected directly via LiveKit.
 *
 *   4. Late joiners request state from existing participants via a
 *      request/response handshake over the MessageBus.
 *
 * Sending uses communicationsController.send() directly rather than the
 * MessageBus class's emit(), because the class's internal flush queue drops
 * subsequent messages. Receiving uses MessageBus.on(), which registers on the
 * global onCommsMessage observable and works reliably.
 */

import type { Entity, IEngine, PBVideoPlayer } from '@dcl/ecs';
import { MessageBus } from '@dcl/sdk/message-bus';
import { send as commsSend } from '~system/CommunicationsController';
import { getExplorerComponents } from '../components';
import { getComponents, LIVEKIT_STREAM_SRC } from '../definitions';
import type { IPlayersHelper } from '../types';
import { isPreview } from './fetch-utils';
import type { SceneAdmin } from './ModerationControl';
import { CAST_SRC_PREFIX, getVideoPlayers } from './VideoControl/utils';
import { clearInterval, setInterval } from './utils';

// ── Types ────────────────────────────────────────────────────────────────────

/** The section of the panel that put the room's stream on a screen: its `src` is the same for both. */
type RoomSource = 'live' | 'dcl-cast';
const parseRoomSource = (value: unknown): RoomSource | undefined =>
  value === 'live' || value === 'dcl-cast' ? value : undefined;
export type VideoSource = 'video-url' | RoomSource;
type SetVideo = Partial<PBVideoPlayer> & { source?: RoomSource };
type VideoState = Pick<PBVideoPlayer, 'src' | 'playing' | 'volume' | 'loop'> & {
  source?: RoomSource;
};

type AnnouncementState = {
  text: string;
  author: string;
  id: string;
};

interface SyncStatePayload {
  video: Array<{ entity: number } & VideoState>;
  announcement: AnnouncementState | null;
}

type MessageHandler = (payload: any, sender: string) => void;

// ── Message identifiers ──────────────────────────────────────────────────────

const MSG = {
  SET_VIDEO: 'admin:set-video',
  SET_ANNOUNCEMENT: 'admin:set-announcement',
  CLEAR_ANNOUNCEMENT: 'admin:clear-announcement',
  REQUEST_STATE: 'admin:request-state',
  SYNC_STATE: 'admin:sync-state',
  SYNC_ADMINS: 'admin:sync-admins',
} as const;

const RESTART_PAUSE_SECONDS = 0.2;
const REQUEST_RETRY_INTERVAL_MS = 1000;
const MAX_REQUEST_ATTEMPTS = 10;

// ── Public interface ─────────────────────────────────────────────────────────

export interface AdminMessageBusInstance {
  emitSetVideo(entity: Entity, props: SetVideo): void;
  /** What the screen plays, as every client keeps it from the bus: the one state of every admin's panel. */
  source(entity: Entity): VideoSource | undefined;
  emitSetAnnouncement(text: string, author?: string, id?: string): void;
  emitClearAnnouncement(): void;
  emitSyncAdmins(): void;
  updateAdminList(admins: SceneAdmin[]): void;
}

let instance: AdminMessageBusInstance | null = null;

export function getAdminMessageBus(): AdminMessageBusInstance {
  if (!instance) throw new Error('AdminMessageBus not initialized');
  return instance;
}

// ── Initialization ───────────────────────────────────────────────────────────

export function initAdminMessageBus(
  engine: IEngine,
  admins: SceneAdmin[],
  adminToolkitUiEntity: Entity,
  playersHelper?: IPlayersHelper,
  onRefetchAdmins?: () => void,
): AdminMessageBusInstance {
  let sceneAdmins = admins;

  const { VideoPlayer, SyncComponents } = getExplorerComponents(engine);
  const { TextAnnouncements, VideoScreen } = getComponents(engine);

  const authoritativeVideo = new Map<Entity, VideoState>();
  const pendingRestarts = new Map<Entity, { src: string; elapsed: number; skipTick: boolean }>();
  const restartPositions = new Map<Entity, { src: string; position: number }>();
  let authoritativeAnnouncement: AnnouncementState | null = null;
  let adminHasActed = false;
  // True once we've applied authoritative state from a *remote* admin. Gates the
  // late-joiner REQUEST_STATE retry below (see the retry block for why).
  let receivedRemoteState = false;

  function isAdminWallet(sender: string): boolean {
    if (isPreview()) return true;
    if (sender === 'self') return true;
    return sceneAdmins.some(admin => admin.address.toLowerCase() === sender.toLowerCase());
  }

  // ── Messaging layer ────────────────────────────────────────────────────────
  //
  // Local delivery: handlers are called synchronously on emit.
  // Remote delivery: communicationsController.send() (bypasses MessageBus flush queue).
  // Remote reception: MessageBus.on() (listens on the global onCommsMessage observable).

  const handlers = new Map<string, MessageHandler>();
  const receiver = new MessageBus();

  function onMessage(type: string, handler: MessageHandler) {
    handlers.set(type, handler);
    receiver.on(type, handler);
  }

  function onAdminMessage(type: string, handler: MessageHandler) {
    onMessage(type, (payload, sender) => {
      if (!isAdminWallet(sender)) return;
      handler(payload, sender);
    });
  }

  function emitMessage(type: string, payload: Record<string, unknown>) {
    const handler = handlers.get(type);
    if (handler) handler(payload, 'self');

    const raw = JSON.stringify({ message: type, payload });
    commsSend({ message: raw }).catch(() => {});
  }

  // ── 1. Disable CRDT sync for VideoPlayer on admin-controlled entities ──────

  for (const vp of getVideoPlayers(engine)) {
    const entity = vp.entity as Entity;
    const sync = SyncComponents.getOrNull(entity);
    if (sync) {
      const withoutVideoPlayer = sync.componentIds.filter(
        (id: number) => id !== VideoPlayer.componentId,
      );
      SyncComponents.createOrReplace(entity, { componentIds: withoutVideoPlayer });
    }
  }

  // ── 2. Seed authoritative state ─────────────────────────────────────────────
  // VideoPlayer: seeded from VideoScreen.defaultURL (deploy-time, trusted).
  // TextAnnouncements: seeded as empty (no default announcement at deploy time).

  authoritativeAnnouncement = { text: '', author: '', id: '' };

  for (const vp of getVideoPlayers(engine)) {
    const entity = vp.entity as Entity;
    const screen = VideoScreen.getOrNull(entity);
    const video = VideoPlayer.getOrNull(entity);
    if (!video) continue;

    const src = screen?.defaultURL || video.src;
    authoritativeVideo.set(entity, {
      src,
      playing: video.playing,
      volume: video.volume,
      loop: video.loop,
    });

    if (video.src !== src) {
      VideoPlayer.getMutable(entity).src = src;
    }
  }

  // ── 3. Register command handlers ───────────────────────────────────────────

  onAdminMessage(MSG.SET_VIDEO, (payload, _sender) => {
    const entity = payload.entity as Entity;
    const current = VideoPlayer.getOrNull(entity);
    if (!current) return;

    const restartPosition = restartPositions.get(entity);
    const hasRestartPosition =
      restartPosition?.src === current.src && restartPosition.position === current.position;
    const restart = payload.playing === true && payload.position === 0;
    if (
      payload.playing !== undefined ||
      payload.src !== undefined ||
      payload.position !== undefined
    ) {
      pendingRestarts.delete(entity);
    }
    const updated: VideoState = {
      src: payload.src ?? current.src,
      playing: restart ? false : (payload.playing ?? current.playing),
      volume: payload.volume ?? current.volume,
      loop: payload.loop ?? current.loop,
      // A message with a `src` says which section sent it; any other message keeps it.
      source:
        payload.src === undefined
          ? authoritativeVideo.get(entity)?.source
          : parseRoomSource(payload.source),
    };
    authoritativeVideo.set(entity, updated);

    const video = VideoPlayer.getMutable(entity);
    video.src = updated.src;
    video.playing = updated.playing;
    video.volume = updated.volume;
    video.loop = updated.loop;
    if (restart) {
      // Apply both stages on every recipient, so batched network delivery cannot collapse them.
      video.position = -1;
      restartPositions.set(entity, { src: updated.src, position: -1 });
      pendingRestarts.set(entity, { src: updated.src, elapsed: 0, skipTick: true });
    } else if (!pendingRestarts.has(entity)) {
      // Clear only our Restart's seek; authored and subsequently changed positions are state.
      if (payload.position !== undefined || hasRestartPosition) video.position = payload.position;
      restartPositions.delete(entity);
    }

    adminHasActed = true;
  });

  engine.addSystem(dt => {
    for (const [entity, pending] of pendingRestarts) {
      const video = VideoPlayer.getOrNull(entity);
      if (!video || video.src !== pending.src) {
        pendingRestarts.delete(entity);
        restartPositions.delete(entity);
        continue;
      }
      // Even a large first dt must leave pause/-1 in one complete SDK update.
      if (pending.skipTick) {
        pending.skipTick = false;
        continue;
      }
      pending.elapsed += dt;
      if (pending.elapsed < RESTART_PAUSE_SECONDS) continue;
      pendingRestarts.delete(entity);
      const auth = authoritativeVideo.get(entity);
      if (auth) auth.playing = true;
      const mutable = VideoPlayer.getMutable(entity);
      mutable.playing = true;
      mutable.position = 0;
      restartPositions.set(entity, { src: pending.src, position: 0 });
    }
  });

  onAdminMessage(MSG.SET_ANNOUNCEMENT, (payload, _sender) => {
    authoritativeAnnouncement = {
      text: payload.text,
      author: payload.author,
      id: payload.id,
    };
    const ta = TextAnnouncements.getMutableOrNull(adminToolkitUiEntity);
    if (!ta) return;
    ta.text = payload.text;
    ta.author = payload.author;
    ta.id = payload.id;
    adminHasActed = true;
  });

  onAdminMessage(MSG.CLEAR_ANNOUNCEMENT, (_payload, _sender) => {
    authoritativeAnnouncement = { text: '', author: '', id: '' };
    const ta = TextAnnouncements.getMutableOrNull(adminToolkitUiEntity);
    if (!ta) return;
    ta.text = '';
    ta.author = '';
    ta.id = '';
    adminHasActed = true;
  });

  // ── 4. State sync for late joiners ─────────────────────────────────────────

  function broadcastCurrentState() {
    const video: SyncStatePayload['video'] = [];
    for (const vp of getVideoPlayers(engine)) {
      const entity = vp.entity as Entity;
      const screen = VideoScreen.getOrNull(entity);
      const current = VideoPlayer.getOrNull(entity);
      if (!current) continue;
      const restarting = pendingRestarts.has(entity);
      const source = authoritativeVideo.get(entity)?.source;
      const defaultSrc = screen?.defaultURL || '';
      const defaultSource =
        defaultSrc === LIVEKIT_STREAM_SRC
          ? 'live'
          : defaultSrc.startsWith(CAST_SRC_PREFIX)
            ? 'dcl-cast'
            : undefined;
      if (!restarting && current.src === defaultSrc && (source ?? defaultSource) === defaultSource)
        continue;
      const { src, playing, volume, loop } = current;
      // Include the target state so a partial reply cannot stop retries for a missing screen.
      video.push({
        entity: entity as number,
        src,
        playing: restarting || playing,
        volume,
        loop,
        source,
      });
    }

    const ta = TextAnnouncements.getOrNull(adminToolkitUiEntity);
    const announcement = ta?.id ? { text: ta.text, author: ta.author ?? '', id: ta.id } : null;

    if (video.length === 0 && !announcement) return;
    emitMessage(MSG.SYNC_STATE, { video, announcement });
  }

  onAdminMessage(MSG.SYNC_STATE, (payload: SyncStatePayload, sender) => {
    // Only a reply that carries video state stops the late-joiner retry (below).
    // An announcement-only SYNC_STATE (video: []) is a valid reply but doesn't
    // deliver the video src the revert system would otherwise clobber, so it must
    // not cancel the retry — same reasoning as not keying on adminHasActed.
    if (sender !== 'self' && payload.video.length > 0) receivedRemoteState = true;
    for (const vs of payload.video) {
      const entity = vs.entity as Entity;
      // A snapshot (including our own broadcast) must not collapse a local Restart's two stages.
      if (pendingRestarts.has(entity)) continue;
      authoritativeVideo.set(entity, {
        src: vs.src,
        playing: vs.playing,
        volume: vs.volume,
        loop: vs.loop,
        source: parseRoomSource(vs.source),
      });
      const video = VideoPlayer.getMutableOrNull(entity);
      if (!video) continue;
      video.src = vs.src;
      if (vs.playing !== undefined) video.playing = vs.playing;
      if (vs.volume !== undefined) video.volume = vs.volume;
      if (vs.loop !== undefined) video.loop = vs.loop;
    }

    if (payload.announcement?.id) {
      authoritativeAnnouncement = { ...payload.announcement };
      const ta = TextAnnouncements.getMutableOrNull(adminToolkitUiEntity);
      if (ta) {
        ta.text = payload.announcement.text;
        ta.author = payload.announcement.author;
        ta.id = payload.announcement.id;
      }
    }

    adminHasActed = true;
  });

  onMessage(MSG.REQUEST_STATE, (_payload, _sender) => {
    if (adminHasActed) broadcastCurrentState();
  });

  playersHelper?.onEnterScene(() => {
    if (adminHasActed) broadcastCurrentState();
  });

  // When an admin signals that the admin list changed, all participants refetch
  onAdminMessage(MSG.SYNC_ADMINS, (_payload, _sender) => {
    onRefetchAdmins?.();
  });

  // Request state from any existing participant that has admin state.
  //
  // REQUEST_STATE and its SYNC_STATE reply are best-effort comms and can be
  // dropped. A lost handshake is NOT benign: the revert system below pins every
  // screen to defaultURL, so a late joiner that misses the reply stays stuck on
  // the default video even though the real cast src arrives over CRDT (it gets
  // reverted every frame). So retry until a remote SYNC_STATE reply lands, bounded
  // by MAX_REQUEST_ATTEMPTS. This only recovers state that predates the join —
  // live changes after joining arrive via SET_VIDEO regardless. The stop signal is
  // receivedRemoteState specifically (a SYNC_STATE from another participant that
  // carries video state), not adminHasActed and not an announcement-only reply:
  // either would stop the retry without ever delivering the video state we're
  // still missing.
  let requestAttempts = 1;

  emitMessage(MSG.REQUEST_STATE, {});

  const requestStateRetry = setInterval(
    engine,
    () => {
      if (receivedRemoteState || requestAttempts >= MAX_REQUEST_ATTEMPTS) {
        clearInterval(engine, requestStateRetry);
        return;
      }
      requestAttempts += 1;
      emitMessage(MSG.REQUEST_STATE, {});
    },
    REQUEST_RETRY_INTERVAL_MS,
  );

  // ── 5. Revert system ───────────────────────────────────────────────────────
  //
  // Attacker CRDT writes bypass SyncComponents (injected directly via LiveKit)
  // but are caught here. Admin commands update authoritativeVideo/Announcement
  // before mutating components, so legitimate changes are never reverted.

  engine.addSystem(() => {
    for (const [entity, authState] of authoritativeVideo) {
      const vp = VideoPlayer.getOrNull(entity);
      if (!vp) continue;
      if (vp.src !== authState.src) {
        const mut = VideoPlayer.getMutable(entity);
        mut.src = authState.src;
        mut.playing = authState.playing;
      }
    }

    if (authoritativeAnnouncement) {
      const ta = TextAnnouncements.getOrNull(adminToolkitUiEntity);
      if (ta && authoritativeAnnouncement.id && ta.id !== authoritativeAnnouncement.id) {
        const mut = TextAnnouncements.getMutable(adminToolkitUiEntity);
        mut.text = authoritativeAnnouncement.text;
        mut.author = authoritativeAnnouncement.author;
        mut.id = authoritativeAnnouncement.id;
      }
    }
  });

  // ── Instance ───────────────────────────────────────────────────────────────

  instance = {
    emitSetVideo(entity: Entity, props: SetVideo) {
      emitMessage(MSG.SET_VIDEO, { entity, ...props } as Record<string, unknown>);
    },

    source(entity: Entity) {
      const { src, source } = authoritativeVideo.get(entity) ?? {};
      if (!src) return undefined;
      if (!src.startsWith(CAST_SRC_PREFIX)) return 'video-url';
      return source ?? (src === LIVEKIT_STREAM_SRC ? 'live' : 'dcl-cast');
    },

    emitSetAnnouncement(text: string, author?: string, id?: string) {
      emitMessage(MSG.SET_ANNOUNCEMENT, {
        text,
        author: author ?? '',
        id: id ?? '',
      });
    },

    emitClearAnnouncement() {
      emitMessage(MSG.CLEAR_ANNOUNCEMENT, {});
    },

    emitSyncAdmins() {
      emitMessage(MSG.SYNC_ADMINS, {});
    },

    updateAdminList(admins: SceneAdmin[]) {
      sceneAdmins = admins;
    },
  };

  return instance;
}
