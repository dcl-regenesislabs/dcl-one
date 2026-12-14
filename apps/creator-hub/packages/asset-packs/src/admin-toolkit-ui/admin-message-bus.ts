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
 *   3. On load, each client seeds the authoritative `src` from
 *      VideoScreen.defaultURL (deploy-time value), read before the first
 *      await of the panel's start. It never reads VideoPlayer.src for it:
 *      a visitor can write that component before the bus starts.
 *      A per-frame revert system enforces this state against any raw CRDT
 *      writes injected directly via LiveKit.
 *
 *   4. Late joiners request state from existing participants via a
 *      request/response handshake over the MessageBus. Only a client that is
 *      running the scene answers, and only an admin's answer is taken, so the
 *      handshake finds nothing when no admin's client runs the scene at that
 *      moment (a browser stops the scene of a hidden tab).
 *
 *   5. The server keeps a copy of each screen (`SceneScreenStore`): the client
 *      of the admin who changes a screen writes it, and every client reads
 *      the scene's screens when the bus starts. The server takes a write only
 *      from an owner or admin of the scene.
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
import type { SceneScreenStore } from './scene-screens';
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
// A change waits this long before it goes to the server, so a dragged slider is one write.
const STORE_WRITE_DELAY_SECONDS = 0.5;
const MAX_STORE_WRITE_ATTEMPTS = 3;
// The waits before each new read of the server's screens after one that got no answer.
const STORE_READ_RETRY_SECONDS = [2, 4, 8, 16];

// ── Public interface ─────────────────────────────────────────────────────────

export interface AdminMessageBusInstance {
  emitSetVideo(entity: Entity, props: SetVideo): void;
  /** What the screen plays, as every client keeps it from the bus: the one state of every admin's panel. */
  source(entity: Entity): VideoSource | undefined;
  /**
   * The `src` of the screen as every client keeps it from the bus. It starts as the screen's
   * `VideoScreen.defaultURL` (empty without one) and changes only with a message from an admin.
   * The bus never takes it from the screen's `VideoPlayer.src`, which a visitor can write.
   * `undefined`: the bus keeps no state for the screen.
   */
  src(entity: Entity): string | undefined;
  emitSetAnnouncement(text: string, author?: string, id?: string): void;
  emitClearAnnouncement(): void;
  emitSyncAdmins(): void;
  updateAdminList(admins: SceneAdmin[]): void;
}

/**
 * The deploy-time `src` of each Admin Tools screen: its `VideoScreen.defaultURL`, empty without
 * one. Call it before the first await of the panel's start, and give the result to
 * `initAdminMessageBus`.
 */
export function readDefaultVideoSources(engine: IEngine): Map<Entity, string> {
  const { VideoScreen } = getComponents(engine);
  const defaults = new Map<Entity, string>();
  for (const vp of getVideoPlayers(engine)) {
    const entity = vp.entity as Entity;
    defaults.set(entity, VideoScreen.getOrNull(entity)?.defaultURL || '');
  }
  return defaults;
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
  defaultSources: Map<Entity, string> = readDefaultVideoSources(engine),
  screenStore?: SceneScreenStore,
): AdminMessageBusInstance {
  let sceneAdmins = admins;

  const { VideoPlayer, SyncComponents } = getExplorerComponents(engine);
  const { TextAnnouncements } = getComponents(engine);

  const authoritativeVideo = new Map<Entity, VideoState>();
  const pendingRestarts = new Map<Entity, { src: string; elapsed: number; skipTick: boolean }>();
  const restartPositions = new Map<Entity, { src: string; position: number }>();
  let authoritativeAnnouncement: AnnouncementState | null = null;
  let adminHasActed = false;
  // True once we've applied authoritative state from a *remote* admin. Gates the
  // late-joiner REQUEST_STATE retry below (see the retry block for why).
  let receivedRemoteState = false;
  // Screens an admin's message set since the bus started: newer than the server's answer.
  const setSinceStart = new Set<Entity>();
  // Screens this client changed and still has to write to the server: seconds waited, attempts.
  const unwritten = new Map<Entity, { waited: number; attempts: number }>();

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
  // VideoPlayer: `src` seeded from `defaultSources` (VideoScreen.defaultURL, deploy-time), never
  // from the component.
  // TextAnnouncements: seeded as empty (no default announcement at deploy time).

  authoritativeAnnouncement = { text: '', author: '', id: '' };

  for (const vp of getVideoPlayers(engine)) {
    const entity = vp.entity as Entity;
    const video = VideoPlayer.getOrNull(entity);
    if (!video) continue;

    const src = defaultSources.get(entity) ?? '';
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
    const kept = authoritativeVideo.get(entity);
    const updated: VideoState = {
      // A message without a `src` keeps the bus's own: the component can hold a visitor's write.
      src: payload.src ?? kept?.src ?? current.src,
      playing: restart ? false : (payload.playing ?? current.playing),
      volume: payload.volume ?? current.volume,
      loop: payload.loop ?? current.loop,
      // A message with a `src` says which section sent it; any other message keeps it.
      source: payload.src === undefined ? kept?.source : parseRoomSource(payload.source),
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
    setSinceStart.add(entity);
    // The client of the admin who made the change writes it: one write for each change.
    if (_sender === 'self' && screenStore) unwritten.set(entity, { waited: 0, attempts: 0 });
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
      const current = VideoPlayer.getOrNull(entity);
      if (!current) continue;
      const restarting = pendingRestarts.has(entity);
      const kept = authoritativeVideo.get(entity);
      const source = kept?.source;
      // The bus's `src`, not the component's: the component can hold a visitor's write.
      const src = kept?.src ?? current.src;
      const defaultSrc = defaultSources.get(entity) ?? '';
      const defaultSource =
        defaultSrc === LIVEKIT_STREAM_SRC
          ? 'live'
          : defaultSrc.startsWith(CAST_SRC_PREFIX)
            ? 'dcl-cast'
            : undefined;
      if (!restarting && src === defaultSrc && (source ?? defaultSource) === defaultSource)
        continue;
      const { playing, volume, loop } = current;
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
      if (sender !== 'self') setSinceStart.add(entity);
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

  // ── 5. The server's copy ───────────────────────────────────────────────────
  //
  // Read once when the bus starts, again after a read with no answer. A screen that an admin's
  // message set meanwhile keeps that state: it is newer than the answer.

  if (screenStore) {
    const store = screenStore;
    let reads = 0;
    const read = () => {
      reads += 1;
      store.read().then(
        screens => {
          if (!screens) return retry();
          for (const stored of screens) {
            const entity = stored.entity as Entity;
            if (!authoritativeVideo.has(entity) || setSinceStart.has(entity)) continue;
            if (pendingRestarts.has(entity)) continue;
            authoritativeVideo.set(entity, {
              src: stored.src,
              playing: stored.playing,
              volume: stored.volume,
              loop: stored.loop,
              source: parseRoomSource(stored.source),
            });
            const video = VideoPlayer.getMutableOrNull(entity);
            if (!video) continue;
            video.src = stored.src;
            if (stored.playing !== undefined) video.playing = stored.playing;
            if (stored.volume !== undefined) video.volume = stored.volume;
            if (stored.loop !== undefined) video.loop = stored.loop;
          }
        },
        () => retry(),
      );
    };
    // Seconds until the next read; `undefined` while none is due. A system that stays: removing
    // one while the engine runs its systems makes it skip the next.
    let nextRead: number | undefined;
    const retry = () => {
      nextRead = STORE_READ_RETRY_SECONDS[reads - 1];
    };
    engine.addSystem(dt => {
      if (nextRead === undefined) return;
      nextRead -= dt;
      if (nextRead > 0) return;
      nextRead = undefined;
      read();
    });
    read();

    let writing = false;
    engine.addSystem(dt => {
      for (const [entity, pending] of unwritten) {
        pending.waited += dt;
        if (writing || pending.waited < STORE_WRITE_DELAY_SECONDS) continue;
        const kept = authoritativeVideo.get(entity);
        if (!kept) {
          unwritten.delete(entity);
          continue;
        }
        unwritten.delete(entity);
        writing = true;
        const attempts = pending.attempts + 1;
        const again = () => {
          // A newer change of the screen is already waiting with its own attempts.
          if (attempts < MAX_STORE_WRITE_ATTEMPTS && !unwritten.has(entity)) {
            unwritten.set(entity, { waited: 0, attempts });
          }
        };
        store
          .write({
            entity: entity as number,
            src: kept.src,
            // A Restart is paused between its two stages; what it leaves is a playing screen.
            playing: pendingRestarts.has(entity) || kept.playing,
            volume: kept.volume === undefined ? undefined : Math.min(1, Math.max(0, kept.volume)),
            loop: kept.loop,
            source: kept.source,
          })
          .then(
            stored => {
              writing = false;
              if (!stored) again();
            },
            () => {
              writing = false;
              again();
            },
          );
        break;
      }
    });
  }

  // ── 6. Revert system ───────────────────────────────────────────────────────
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

    src(entity: Entity) {
      return authoritativeVideo.get(entity)?.src;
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
