// One Cast connection to the scene's LiveKit room. Browser only: livekit-client is loaded on
// first use, so the server bundle never imports it.
import type { ConnectionState, Room, RoomEvent as RoomEventEnum, Track, TrackPublication } from "livekit-client";

import type { CastCredentials } from "@/data/lib/catalyst/cast";

import { claimPresenter } from "./presenter";
import { isPerson, type CastSource, type StageCandidate } from "./stage";

/** Remote media that did not advance for this long is stalled (seen 6 to 8 s after its last frame). */
export const STALL_MS = 6_000;
const SAMPLE_MS = 2_000;
/** A reconnection that lasts this long ends the session, and the page joins again or says so.
 * LiveKit's own end can never come: Firefox closes a refused signal socket with no `open` and no
 * `error` event, livekit-client 2.22.4 waits for one of the two with its connect lock held, and
 * every later attempt waits for that lock. A watcher loses nothing in a new join. A streamer
 * loses its screen share and must press Rejoin, so it waits as long as LiveKit's own retries
 * are known to succeed (a 90 s outage). */
export const RECONNECT_LIMIT_MS = { watcher: 30_000, streamer: 120_000 };
/** livekit's `DisconnectReason` values the server chose: DUPLICATE_IDENTITY, PARTICIPANT_REMOVED,
 * ROOM_DELETED, ROOM_CLOSED. Any other end of the room is a lost connection. */
const SERVER_ENDED = [2, 4, 5, 10];
/** livekit's `SubscriptionError.SE_CODEC_UNSUPPORTED`. */
const CODEC_UNSUPPORTED = 1;
/** livekit's `ParticipantKind.INGRESS`: the RTMP ingress of a stream key. */
const INGRESS = 1;
/** An RTMP ingress publishes its sound first and its video 0 to 11.2 s later (40 pushes). One
 * with no video after this long is a Cast with no video. */
export const INGRESS_VIDEO_MS = 15_000;

export type StageTrack = StageCandidate & {
  /** Stable key for rendering. */
  key: string;
  track: Track;
};

export type CastSession = {
  /** Every subscribed or local track, live. */
  tracks: () => StageTrack[];
  /** This connection's LiveKit identity. */
  identity: () => string;
  /** The people in the room (`isPerson`), this page included one time. `own`: the identities of
   * the page's earlier connections, which the room lists until the server reports that they left
   * (seen 2.7 s after a watcher left). */
  participantCount: (own?: ReadonlySet<string>) => number;
  /** Another participant has an unmuted track: the Cast is live. */
  onAir: () => boolean;
  /** Another participant has an unmuted video, subscribed or not, or an RTMP ingress on air has
   * `INGRESS_VIDEO_MS` to publish its video: the stage must get a picture. */
  videoOnAir: () => boolean;
  /** The codec (`video/H264`) of a video on air that the server refused to send, because this
   * browser listed no decoder for it when it connected. The refusal holds for the connection,
   * also when the browser gets the decoder later: only a new join gets the video. */
  undecodable: () => string | null;
  /** What LiveKit restores: `signal` (media can still flow), or `all` (none does; also while the
   * server reports this page's media lost). Null while connected. */
  reconnecting: () => "signal" | "all" | null;
  /** Fires on any change of tracks, participants, audio playback or connection. */
  subscribe: (listener: () => void) => () => void;
  setMicrophone: (on: boolean) => Promise<void>;
  setCamera: (on: boolean) => Promise<void>;
  /** False when the browser refused or the viewer cancelled the picker. */
  setScreenShare: (on: boolean) => Promise<boolean>;
  isPublishing: (source: "microphone" | "camera" | "screen_share") => boolean;
  /** False while the browser blocks playback until a user gesture (Safari): the room says so and
   * a remote audio element is paused. The room alone can be wrong: it also says so when its
   * AudioContext is not running 200 ms after the join (Firefox), with every element playing. */
  canPlaybackAudio: () => boolean;
  /** Unblocks audio playback; call it from a click. */
  startAudio: () => Promise<void>;
  /** True once the room is gone: the server closed it, removed us, or reconnection gave up or
   * lasted its `RECONNECT_LIMIT_MS`. */
  disconnected: () => boolean;
  /** The server ended it on purpose (a kick, a ban, a deleted room): a new join needs a click. */
  removed: () => boolean;
  disconnect: () => Promise<void>;
};

/** What a streamer publishes on joining. */
export type Publish = { microphone: boolean; camera: boolean };

function candidate(pub: TrackPublication, identity: string, local: boolean, stalled: Set<Track>): StageTrack | null {
  const track = pub.track;
  if (!track) return null;
  return {
    key: `${identity}/${pub.trackSid}`,
    identity,
    source: pub.source as CastSource,
    muted: pub.isMuted,
    local,
    stalled: stalled.has(track),
    picture: track.attachedElements.some((element) => {
      const video = element as HTMLVideoElement;
      return video.videoWidth > 0 && video.readyState >= 2;
    }),
    track,
  };
}

/** The events that change what a Cast page shows. */
function watchedEvents(RoomEvent: typeof RoomEventEnum): RoomEventEnum[] {
  return [
    RoomEvent.TrackPublished,
    RoomEvent.TrackUnpublished,
    RoomEvent.TrackSubscribed,
    RoomEvent.TrackUnsubscribed,
    // `TrackUnsubscribed` comes while the publication still has its track; this one comes after.
    RoomEvent.TrackSubscriptionStatusChanged,
    RoomEvent.TrackMuted,
    RoomEvent.TrackUnmuted,
    RoomEvent.LocalTrackPublished,
    RoomEvent.LocalTrackUnpublished,
    RoomEvent.ParticipantConnected,
    RoomEvent.ParticipantDisconnected,
    RoomEvent.AudioPlaybackStatusChanged,
  ];
}

/** A count that grows while a remote track's media arrives: decoded frames, or audio packets. */
async function progressOf(track: Track): Promise<number> {
  let count = NaN;
  const stats = await track.getRTCStatsReport().catch(() => undefined);
  stats?.forEach((r) => {
    // A report with neither field is NaN, as no report is.
    if (r.type === "inbound-rtp") count = Number(r.framesDecoded ?? r.packetsReceived ?? NaN);
  });
  return count;
}

/** Wraps a connected room. Exported for tests, which pass a stand-in room. */
export function sessionOf(
  room: Room,
  RoomEvent: typeof RoomEventEnum,
  reconnectLimitMs = RECONNECT_LIMIT_MS.watcher,
): CastSession {
  const listeners = new Set<() => void>();
  const notify = () => listeners.forEach((l) => l());
  for (const ev of watchedEvents(RoomEvent)) room.on(ev, notify);
  // Only this page's own quality is read (`reconnecting`).
  room.on(RoomEvent.ConnectionQualityChanged, (_quality, participant) => {
    if (participant === room.localParticipant) notify();
  });
  const remotes = () => [...room.remoteParticipants.values()];
  const remotePubs = () => remotes().flatMap((p) => [...p.trackPublications.values()]);

  // Each remote track's count and when it last moved.
  const progress = new WeakMap<Track, { count: number; at: number }>();
  let stalled = new Set<Track>();
  const sample = async () => {
    const next = new Set<Track>();
    for (const { track, isMuted, isEnabled } of remotePubs()) {
      if (!track) continue;
      // A muted track, and one the page switched off (not on the stage, a hidden tab), sends
      // nothing by design. NaN equals nothing, so such a track is never stalled.
      const count = isMuted || !isEnabled ? NaN : await progressOf(track);
      const last = progress.get(track);
      if (last?.count !== count) progress.set(track, { count, at: Date.now() });
      else if (Date.now() - last.at >= STALL_MS) next.add(track);
    }
    if (next.size !== stalled.size || [...next].some((t) => !stalled.has(t))) {
      stalled = next;
      notify();
    }
  };
  const sampler = setInterval(() => void sample(), SAMPLE_MS);

  // An element that starts to play changes `canPlaybackAudio`, one that has its first frame
  // changes `picture`, and no room event says so.
  room.on(RoomEvent.TrackSubscribed, (track) =>
    track.on("elementAttached", (element) => {
      element.addEventListener("playing", notify);
      element.addEventListener("loadeddata", notify);
      element.addEventListener("loadedmetadata", notify);
    }),
  );
  const audioElements = () =>
    remotePubs().flatMap((pub) => (pub.kind === "audio" ? (pub.track?.attachedElements ?? []) : []));

  const refused = new Set<TrackPublication>();
  room.on(RoomEvent.TrackSubscriptionFailed, (sid, participant, reason) => {
    const pub = participant.trackPublications.get(sid);
    if (pub && reason === CODEC_UNSUPPORTED) refused.add(pub);
    notify();
  });

  // When each RTMP ingress was first on air with no video. A read starts the wait: the room has
  // no event for an ingress that was there before this page.
  const soundOnlySince = new WeakMap<object, number>();
  const videoToCome = () =>
    remotes().some((p) => {
      if (p.kind !== INGRESS || ![...p.trackPublications.values()].some((pub) => !pub.isMuted)) return false;
      const since = soundOnlySince.get(p) ?? Date.now();
      if (!soundOnlySince.has(p)) {
        soundOnlySince.set(p, since);
        setTimeout(notify, INGRESS_VIDEO_MS);
      }
      return Date.now() - since < INGRESS_VIDEO_MS;
    });

  // livekit-client's `ConnectionState`, set before anyone is told: a listener reads
  // `disconnected() === true`.
  type StoppableTrack = { stop?: () => void };
  const stopTrack = (track: unknown) => {
    try {
      (track as StoppableTrack | undefined)?.stop?.();
    } catch {
      // Best-effort local media cleanup.
    }
  };
  const pubTracks = (pub: { track?: unknown; audioTrack?: unknown; videoTrack?: unknown } | undefined) =>
    pub ? [pub.track, pub.audioTrack, pub.videoTrack].filter(Boolean) : [];
  const stopPubTracks = (pub: { track?: unknown; audioTrack?: unknown; videoTrack?: unknown } | undefined) => {
    for (const track of pubTracks(pub)) stopTrack(track);
  };
  const ownedLocalTracks = new Set<StoppableTrack>();
  const ownedBySource = new Map<CastSource, Set<StoppableTrack>>();
  const sourceOp = new Map<CastSource, Promise<unknown>>();
  const sourceGen = new Map<CastSource, number>();
  const nextGen = (source: CastSource): number => {
    const gen = (sourceGen.get(source) ?? 0) + 1;
    sourceGen.set(source, gen);
    return gen;
  };
  const currentGen = (source: CastSource): number => sourceGen.get(source) ?? 0;
  const normalizeSource = (source: unknown): CastSource | null => {
    if (source === "microphone" || source === "camera") return source;
    if (source === "screen_share" || source === "screen_share_audio") return "screen_share";
    return null;
  };
  const ownTrack = (source: CastSource | null, track: unknown) => {
    if (!track || typeof track !== "object") return;
    const t = track as StoppableTrack;
    ownedLocalTracks.add(t);
    if (source) {
      let bucket = ownedBySource.get(source);
      if (!bucket) {
        bucket = new Set();
        ownedBySource.set(source, bucket);
      }
      bucket.add(t);
    }
  };
  const dropOwnedTrack = (track: unknown) => {
    if (!track || typeof track !== "object") return;
    const t = track as StoppableTrack;
    ownedLocalTracks.delete(t);
    for (const bucket of ownedBySource.values()) bucket.delete(t);
  };
  const desiredEnabled = new Map<CastSource, boolean>();
  const isTrackEnded = (track: unknown) =>
    (track as { mediaStreamTrack?: { readyState?: string } } | null | undefined)?.mediaStreamTrack?.readyState === "ended";
  const serializeSource = <T,>(source: CastSource, fn: () => Promise<T>): Promise<T> => {
    const prev = sourceOp.get(source);
    // Start immediately when idle so browser user-gesture activation reaches getDisplayMedia.
    const next = prev ? prev.then(fn, fn) : fn();
    const cleanup = next
      .then(
        () => undefined,
        () => undefined,
      )
      .then(() => {
        if (sourceOp.get(source) === cleanup) sourceOp.delete(source);
      });
    sourceOp.set(source, cleanup);
    return next;
  };

  let link: `${ConnectionState}` = "connected";
  let closed = false;
  let limit: ReturnType<typeof setTimeout> | undefined;
  const settle = (to: `${ConnectionState}`) => {
    // Local disconnect is terminal for this session: a late LiveKit `connected` or
    // reconnection event while `room.disconnect()` is pending cannot revive it.
    if (closed) return;
    link = to;
    if (to === "disconnected") {
      closed = true;
      for (const s of ["microphone", "camera", "screen_share"] as const) nextGen(s);
      clearTimeout(limit);
      limit = undefined;
      clearInterval(sampler);
      // Stop every owned local track (including tracks temporarily unpublished during
      // reconnect or still awaiting publishTrack) plus any publication on the room.
      for (const track of ownedLocalTracks) stopTrack(track);
      ownedLocalTracks.clear();
      ownedBySource.clear();
      for (const pub of room.localParticipant.trackPublications.values()) {
        stopPubTracks(pub);
      }
    } else if (to === "reconnecting" || to === "signalReconnecting") {
      limit ??= setTimeout(() => {
        // Settle locally first so a stalled room.disconnect() lock cannot trap the watcher
        // on "Reconnecting..." or keep the sampler running.
        settle("disconnected");
        void room.disconnect().catch(() => {});
      }, reconnectLimitMs);
    } else {
      clearTimeout(limit);
      limit = undefined;
    }
    notify();
  };
  // The room gives its reason with `Disconnected`, after the state change: the end settles there.
  let removed = false;
  room.on(RoomEvent.ConnectionStateChanged, (to) => {
    if (to !== "disconnected") settle(to);
  });
  room.on(RoomEvent.Disconnected, (reason) => {
    if (!closed) removed = SERVER_ENDED.includes(reason ?? 0);
    settle("disconnected");
  });
  room.on(RoomEvent.LocalTrackPublished, (pub) => {
    const src = normalizeSource(pub?.source);
    if (closed || (src && desiredEnabled.get(src) === false)) {
      stopPubTracks(pub);
      for (const t of pubTracks(pub)) dropOwnedTrack(t);
      if (src === "screen_share") {
        for (const t of pubTracks(pub)) {
          try {
            void room.localParticipant.unpublishTrack?.(t as never, true)?.catch?.(() => {});
          } catch {
            // Best-effort unpublish.
          }
        }
      } else {
        try {
          void (pub as { mute?: () => Promise<unknown> })?.mute?.()?.catch?.(() => {});
        } catch {
          // Best-effort mute.
        }
      }
      return;
    }
    for (const t of pubTracks(pub)) ownTrack(src, t);
  });
  room.on(RoomEvent.LocalTrackUnpublished, (pub) => {
    // During full reconnect LiveKit temporarily unpublishes local publications without
    // stopping their tracks before republishing; keep ownership until connected.
    if (link !== "connected") return;
    for (const t of pubTracks(pub)) dropOwnedTrack(t);
  });

  const matchesSource = (src: unknown, source: CastSource) =>
    src === source || (source === "screen_share" && src === "screen_share_audio");
  const stopOwnedSource = (source: CastSource) => {
    // Keep camera/mic ownership during reconnect so a disconnect while LiveKit is
    // republishing can still stop the track even if trackPublications is empty.
    const dropNow = link === "connected" || source === "screen_share";
    const bucket = ownedBySource.get(source);
    if (bucket) {
      for (const t of [...bucket]) {
        if (source !== "screen_share") {
          try {
            void (t as { mute?: () => Promise<unknown> })?.mute?.()?.catch?.(() => {});
          } catch {
            // Best-effort mute.
          }
        }
        stopTrack(t);
        if (dropNow) dropOwnedTrack(t);
      }
    }
    for (const p of [...room.localParticipant.trackPublications.values()]) {
      if (matchesSource(p.source, source)) {
        if (source !== "screen_share") {
          try {
            void (p as { mute?: () => Promise<unknown> })?.mute?.()?.catch?.(() => {});
          } catch {
            // Best-effort mute.
          }
        }
        for (const t of pubTracks(p)) {
          stopTrack(t);
          if (dropNow) dropOwnedTrack(t);
        }
      }
    }
  };

  const enableSource = (source: CastSource): Promise<boolean> => {
    if (closed) return Promise.resolve(false);
    desiredEnabled.set(source, true);
    // Only disableSource and disconnect advance sourceGen so repeated enables never
    // cancel or stop an active capture.
    const gen = currentGen(source);
    return serializeSource(source, async () => {
      if (closed || currentGen(source) !== gen) return false;
      const existing = room.localParticipant.getTrackPublication(source as Track.Source);
      // Display capture tracks cannot be restarted by LiveKit once ended: if there is no
      // live screen_share publication (or the owned display video track ended while paired
      // audio remained live), stop and clear leftover screen tracks so the new picker
      // capture goes through createScreenTracks and is owned by this session immediately.
      let reusableExisting = existing;
      if (source === "screen_share") {
        const bucket = ownedBySource.get("screen_share");
        const hasLiveScreenVideo =
          (existing && !isTrackEnded(existing.track)) ||
          (bucket
            ? [...bucket].some(
                (t) =>
                  (t as { source?: unknown }).source !== "screen_share_audio" &&
                  !isTrackEnded(t),
              )
            : false);
        if (!hasLiveScreenVideo) {
          reusableExisting = undefined;
          if (bucket) {
            for (const t of [...bucket]) {
              stopTrack(t);
              dropOwnedTrack(t);
            }
          }
          for (const p of [...room.localParticipant.trackPublications.values()]) {
            if (p.source === "screen_share" || p.source === "screen_share_audio") {
              for (const t of pubTracks(p)) {
                stopTrack(t);
                dropOwnedTrack(t);
                try {
                  void room.localParticipant.unpublishTrack?.(t as never, true)?.catch?.(() => {});
                } catch {
                  // Best-effort unpublish of ended screen publications.
                }
              }
            }
          }
        }
      }
      // Delegate to LiveKit when a reusable existing publication or owned track exists
      // (including mic/camera tracks whose mediaStreamTrack ended on mute or during
      // reconnect, since ownership is retained while not connected). Brand-new captures
      // started during reconnect still go through createTracks/createScreenTracks so the
      // session owns them immediately and can stop them on disable or leave.
      if (reusableExisting || (ownedBySource.get(source)?.size ?? 0) > 0) {
        const pub =
          source === "microphone"
            ? await room.localParticipant.setMicrophoneEnabled(true)
            : source === "camera"
              ? await room.localParticipant.setCameraEnabled(true)
              : await room.localParticipant.setScreenShareEnabled(true, { audio: true });
        if (closed || currentGen(source) !== gen) {
          stopPubTracks(pub);
          return false;
        }
        for (const t of pubTracks(pub)) ownTrack(source, t);
        return pub !== undefined;
      }
      const created =
        source === "microphone"
          ? await room.localParticipant.createTracks({ audio: true })
          : source === "camera"
            ? await room.localParticipant.createTracks({ video: true })
            : await room.localParticipant.createScreenTracks({ audio: true });
      if (closed || currentGen(source) !== gen) {
        for (const track of created) stopTrack(track);
        return false;
      }
      if (created.length === 0) return false;
      for (const track of created) ownTrack(source, track);
      try {
        const published = await Promise.all(created.map((track) => room.localParticipant.publishTrack(track)));
        if (closed || currentGen(source) !== gen) {
          for (const track of created) {
            stopTrack(track);
            dropOwnedTrack(track);
          }
          for (const pub of published) {
            stopPubTracks(pub);
            for (const t of pubTracks(pub)) dropOwnedTrack(t);
          }
          return false;
        }
        for (const pub of published) {
          for (const t of pubTracks(pub)) ownTrack(source, t);
        }
        return published.length > 0;
      } catch (err) {
        for (const track of created) {
          stopTrack(track);
          dropOwnedTrack(track);
        }
        throw err;
      }
    });
  };

  const disableSource = (source: CastSource): Promise<void> => {
    desiredEnabled.set(source, false);
    nextGen(source);
    // Stop owned local tracks synchronously before awaiting LiveKit so disabling a
    // source turns off local capture even if LiveKit is stalled on reconnect or rejects.
    stopOwnedSource(source);
    return serializeSource(source, async () => {
      try {
        const pub =
          source === "microphone"
            ? await room.localParticipant.setMicrophoneEnabled(false)
            : source === "camera"
              ? await room.localParticipant.setCameraEnabled(false)
              : await room.localParticipant.setScreenShareEnabled(false);
        if (closed) stopPubTracks(pub);
      } finally {
        const matches = (src: unknown) =>
          source === "screen_share"
            ? src === "screen_share" || src === "screen_share_audio"
            : src === source;
        for (const p of [...room.localParticipant.trackPublications.values()]) {
          if (!matches(p.source)) continue;
          if (source === "screen_share") {
            for (const t of pubTracks(p)) {
              try {
                await room.localParticipant.unpublishTrack?.(t as never, true);
              } catch {
                // Best-effort unpublish.
              }
              stopTrack(t);
              dropOwnedTrack(t);
            }
          } else {
            try {
              await (p as { mute?: () => Promise<unknown> }).mute?.();
            } catch {
              // Best-effort mute.
            }
          }
        }
        stopOwnedSource(source);
      }
    });
  };

  return {
    tracks: () => {
      const out: StageTrack[] = [];
      const local = room.localParticipant;
      for (const pub of local.trackPublications.values()) {
        const c = candidate(pub, local.identity, true, stalled);
        if (c) out.push(c);
      }
      for (const p of room.remoteParticipants.values()) {
        for (const pub of p.trackPublications.values()) {
          const c = candidate(pub, p.identity, false, stalled);
          if (c) out.push(c);
        }
      }
      return out;
    },
    identity: () => room.localParticipant.identity,
    participantCount: (own) =>
      1 + remotes().filter((p) => !own?.has(p.identity) && isPerson(p.identity, p.trackPublications.size > 0)).length,
    onAir: () => remotePubs().some((pub) => !pub.isMuted),
    videoOnAir: () => remotePubs().some((pub) => !pub.isMuted && pub.kind === "video") || videoToCome(),
    // A refused track still comes for a moment: it is undecodable while it has none.
    undecodable: () => remotePubs().find((pub) => refused.has(pub) && !pub.track && !pub.isMuted)?.mimeType ?? null,
    reconnecting: () =>
      closed
        ? null
        : link === "signalReconnecting"
          ? "signal"
          : link === "reconnecting" || room.localParticipant.connectionQuality === "lost"
            ? "all"
            : null,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    setMicrophone: async (on) => {
      if (on) await enableSource("microphone");
      else await disableSource("microphone");
      notify();
    },
    setCamera: async (on) => {
      if (on) await enableSource("camera");
      else await disableSource("camera");
      notify();
    },
    setScreenShare: async (on) => {
      try {
        if (on) return await enableSource("screen_share");
        await disableSource("screen_share");
        return !closed;
      } catch {
        return false;
      } finally {
        notify();
      }
    },
    isPublishing: (source) => {
      for (const pub of room.localParticipant.trackPublications.values()) {
        if (pub.source === source && pub.track && !pub.isMuted) return true;
      }
      return false;
    },
    canPlaybackAudio: () => room.canPlaybackAudio || !audioElements().some((element) => element.paused),
    startAudio: async () => {
      await room.startAudio();
      notify();
    },
    disconnected: () => link === "disconnected",
    removed: () => removed,
    disconnect: async () => {
      const wasConnected = link !== "disconnected";
      // Settle locally first so a stuck livekit-client disconnect lock never traps callers in
      // "ending" or leaves the stall sampler running.
      settle("disconnected");
      if (!wasConnected) return;
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await Promise.race([
          room.disconnect(),
          new Promise<void>((resolve) => {
            timer = setTimeout(resolve, 2_000);
          }),
        ]);
      } catch {
        // Already settled locally.
      } finally {
        clearTimeout(timer);
      }
    },
  };
}

/** Calls `onLost` one time when the session's room is gone, with `removed()`. It reads the room
 * when it starts to listen: a room that ended between the join and this call had no listener.
 * Answers the unsubscribe. */
export function onRoomLost(session: CastSession, onLost: (removed: boolean) => void): () => void {
  let told = false;
  const read = () => {
    if (told || !session.disconnected()) return;
    told = true;
    onLost(session.removed());
  };
  const stop = session.subscribe(read);
  read();
  return stop;
}

/** Connects with the token the gatekeeper minted. A streamer then publishes what `publish` names
 * (a missing device is skipped, not fatal: a microphone and a screen share make a Cast) and
 * claims the room's presentation; a watcher's token is subscribe-only and publishes nothing. */
export async function joinCast(
  credentials: CastCredentials,
  opts: { publish?: Publish; signal?: AbortSignal } = {},
): Promise<CastSession> {
  const { Room, RoomEvent } = await import("livekit-client");
  const room: Room = new Room({ adaptiveStream: true, dynacast: true });
  const session = sessionOf(room, RoomEvent, RECONNECT_LIMIT_MS[opts.publish ? "streamer" : "watcher"]);
  const onAbort = () => {
    void session.disconnect().catch(() => {});
  };
  opts.signal?.addEventListener("abort", onAbort, { once: true });
  try {
    if (opts.signal?.aborted) {
      await session.disconnect().catch(() => {});
      throw new DOMException("Join cancelled", "AbortError");
    }
    await room.connect(credentials.url, credentials.token);
    if (opts.signal?.aborted) {
      await session.disconnect().catch(() => {});
      throw new DOMException("Join cancelled", "AbortError");
    }
    const publish = opts.publish;
    if (publish) {
      const enabled = await Promise.allSettled([
        publish.microphone ? session.setMicrophone(true) : Promise.resolve(),
        publish.camera ? session.setCamera(true) : Promise.resolve(),
      ]);
      if (opts.signal?.aborted) {
        await session.disconnect().catch(() => {});
        throw new DOMException("Join cancelled", "AbortError");
      }
      if (enabled.every((r) => r.status === "rejected")) {
        await session.disconnect().catch(() => {});
        throw (enabled[0] as PromiseRejectedResult).reason;
      }
      claimPresenter(room, RoomEvent);
    }
    return session;
  } catch (err) {
    await session.disconnect().catch(() => {});
    throw err;
  } finally {
    opts.signal?.removeEventListener("abort", onAbort);
  }
}

/** This browser lists a decoder for `mimeType`. A new Firefox profile lists H.264 only after it
 * has fetched the codec, in about its first minute. */
export function canDecode(mimeType: string): boolean {
  const codecs = globalThis.RTCRtpReceiver?.getCapabilities?.("video")?.codecs ?? [];
  return codecs.some((codec) => codec.mimeType.toLowerCase() === mimeType.toLowerCase());
}

/** Which of the camera and microphone this browser may open, each asked for on its own so a
 * machine without a camera still streams its microphone and screen. */
export async function probeDevices(): Promise<Publish> {
  const md = typeof navigator !== "undefined" ? navigator.mediaDevices : undefined;
  if (!md?.getUserMedia) return { microphone: false, camera: false };
  const probe = async (constraints: MediaStreamConstraints) => {
    try {
      const stream = await md.getUserMedia(constraints);
      stream.getTracks().forEach((t) => t.stop());
      return true;
    } catch {
      return false;
    }
  };
  const microphone = await probe({ audio: true });
  const camera = await probe({ video: true });
  return { microphone, camera };
}
