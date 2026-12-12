import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DisconnectReason,
  ParticipantKind,
  SubscriptionError,
  type Room,
  type RoomEvent as RoomEventEnum,
} from "livekit-client";

import {
  INGRESS_VIDEO_MS,
  RECONNECT_LIMIT_MS,
  STALL_MS,
  canDecode,
  joinCast,
  onRoomLost,
  sessionOf,
  type LiveKitEnums,
  type RoomLoss,
} from "./session";

// The string values of livekit-client's RoomEvent members this module listens to.
const RoomEvent = {
  TrackPublished: "trackPublished",
  TrackUnpublished: "trackUnpublished",
  TrackSubscribed: "trackSubscribed",
  TrackUnsubscribed: "trackUnsubscribed",
  TrackSubscriptionStatusChanged: "trackSubscriptionStatusChanged",
  TrackSubscriptionFailed: "trackSubscriptionFailed",
  TrackMuted: "trackMuted",
  TrackUnmuted: "trackUnmuted",
  LocalTrackPublished: "localTrackPublished",
  LocalTrackUnpublished: "localTrackUnpublished",
  ParticipantConnected: "participantConnected",
  ParticipantDisconnected: "participantDisconnected",
  AudioPlaybackStatusChanged: "audioPlaybackChanged",
  ConnectionStateChanged: "connectionStateChanged",
  Disconnected: "disconnected",
  ConnectionQualityChanged: "connectionQualityChanged",
} as unknown as typeof RoomEventEnum;

const LK: LiveKitEnums = { RoomEvent, DisconnectReason, SubscriptionError, ParticipantKind };

type Pub = { source: string; trackSid: string; isMuted: boolean; track: object | undefined; isEnabled?: boolean; kind?: string; mimeType?: string };

function standInRoom() {
  const handlers = new Map<string, Array<(...args: unknown[]) => void>>();
  const local = { identity: "stream:p:1", connectionQuality: "excellent", trackPublications: new Map<string, Pub>() } as {
    identity: string;
    connectionQuality: string;
    trackPublications: Map<string, Pub>;
    getTrackPublication: ReturnType<typeof vi.fn>;
    createTracks: ReturnType<typeof vi.fn>;
    createScreenTracks: ReturnType<typeof vi.fn>;
    publishTrack: ReturnType<typeof vi.fn>;
    unpublishTrack: ReturnType<typeof vi.fn>;
    setMicrophoneEnabled: ReturnType<typeof vi.fn>;
    setCameraEnabled: ReturnType<typeof vi.fn>;
    setScreenShareEnabled: ReturnType<typeof vi.fn>;
  };
  const room = {
    canPlaybackAudio: true,
    state: "connected",
    localParticipant: local,
    remoteParticipants: new Map<string, { identity: string; kind?: number; trackPublications: Map<string, Pub> }>(),
    on: (ev: string, fn: (...args: unknown[]) => void) => {
      handlers.set(ev, [...(handlers.get(ev) ?? []), fn]);
      return room;
    },
    emit: (ev: string, ...args: unknown[]) => handlers.get(ev)?.forEach((fn) => fn(...args)),
    disconnect: vi.fn(async () => {}),
    startAudio: vi.fn(async () => {
      room.canPlaybackAudio = true;
    }),
  };
  local.getTrackPublication = vi.fn((source: string) =>
    [...local.trackPublications.values()].find((p) => p.source === source),
  );
  local.createTracks = vi.fn(async () => []);
  local.createScreenTracks = vi.fn(async () => []);
  local.publishTrack = vi.fn(async (track: unknown) => ({ track }));
  local.unpublishTrack = vi.fn(async () => undefined);
  local.setMicrophoneEnabled = vi.fn();
  local.setCameraEnabled = vi.fn();
  local.setScreenShareEnabled = vi.fn();
  return room;
}

/** A remote camera whose decoded-frame counter the test moves. */
function remoteCamera(room: ReturnType<typeof standInRoom>, pub: Partial<Pub> = {}) {
  const media = { frames: 0 };
  const track = {
    attachedElements: [] as Array<{ videoWidth: number; readyState: number }>,
    getRTCStatsReport: async () => new Map([["in", { type: "inbound-rtp", framesDecoded: media.frames }]]),
  };
  const all: Pub = { source: "camera", kind: "video", trackSid: "TR_v", isMuted: false, isEnabled: true, track, ...pub };
  room.remoteParticipants.set("s", { identity: "stream:place:uuid", trackPublications: new Map([["v", all]]) });
  return Object.assign(media, { track });
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("sessionOf", () => {
  it("counts people: itself, watchers and publishing streamers, not the bot, the ingress, the scene's server or a silent stream connection", () => {
    const room = standInRoom();
    const pubs = new Map([["a", { source: "camera", trackSid: "TR_a", isMuted: false, track: {} }]]);
    for (const [identity, trackPublications] of [
      ["presentation-bot:room:access:uuid", pubs],
      ["authoritative-server", pubs],
      ["0b9d2f6e-1c57-4c1e-9a53-0d7c1c2a4e11-streamer", pubs],
      ["stream:place:access:control", new Map<string, Pub>()],
      ["watch:room:uuid", new Map<string, Pub>()],
      ["stream:place:access:speaker", pubs],
    ] as const) {
      room.remoteParticipants.set(identity, { identity, trackPublications });
    }
    expect(sessionOf(room as unknown as Room, LK).participantCount()).toBe(3);
  });

  it("counts the page one time while the room of a new join lists the page's earlier connection", () => {
    // The page joined again: the server reports 2.7 s later that the first connection left.
    const room = standInRoom();
    room.localParticipant.identity = "watch:room:second";
    for (const identity of ["watch:room:other", "0b9d2f6e-1c57-4c1e-9a53-0d7c1c2a4e11-streamer", "watch:room:first"]) {
      room.remoteParticipants.set(identity, { identity, trackPublications: new Map<string, Pub>() });
    }
    const s = sessionOf(room as unknown as Room, LK);
    const own = new Set(["watch:room:first"]);
    expect(s.participantCount(own)).toBe(2);
    room.remoteParticipants.delete("watch:room:first");
    room.emit(RoomEvent.ParticipantDisconnected);
    expect(s.participantCount(own)).toBe(2);
    expect(s.identity()).toBe("watch:room:second");
  });

  it("is on air only while another participant has an unmuted track", () => {
    const room = standInRoom();
    const pub = (isMuted: boolean): Pub => ({ source: "camera", trackSid: "TR_a", isMuted, track: undefined });
    const s = sessionOf(room as unknown as Room, LK);
    const theirs = new Map([["a", pub(true)]]);
    room.localParticipant.trackPublications.set("a", pub(false));
    room.remoteParticipants.set("s", { identity: "stream:place:access:uuid", trackPublications: theirs });
    expect(s.onAir()).toBe(false);
    theirs.set("a", pub(false));
    expect(s.onAir()).toBe(true);
  });

  /** An RTMP ingress (livekit's `ParticipantKind.INGRESS`) that joins and publishes its sound. */
  function ingressWithSound(room: ReturnType<typeof standInRoom>) {
    const pubs = new Map<string, Pub>();
    room.remoteParticipants.set("i", {
      identity: "0b9d2f6e-1c57-4c1e-9a53-0d7c1c2a4e11-streamer",
      kind: ParticipantKind.INGRESS,
      trackPublications: pubs,
    });
    room.emit(RoomEvent.ParticipantConnected);
    vi.advanceTimersByTime(25);
    pubs.set("a", { source: "microphone", kind: "audio", trackSid: "TR_a", isMuted: false, track: {} });
    room.emit(RoomEvent.TrackPublished);
    return pubs;
  }

  it("must get a picture from an RTMP ingress on air whose video is published 4.6 s after its sound", () => {
    vi.useFakeTimers();
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const pubs = ingressWithSound(room);
    expect([s.onAir(), s.videoOnAir()]).toEqual([true, true]);
    vi.advanceTimersByTime(4_590);
    expect(s.videoOnAir()).toBe(true);
    pubs.set("v", { source: "camera", kind: "video", trackSid: "TR_v", isMuted: false, track: undefined });
    room.emit(RoomEvent.TrackPublished);
    vi.advanceTimersByTime(INGRESS_VIDEO_MS);
    expect(s.videoOnAir()).toBe(true);
  });

  it("takes an RTMP ingress with no video after INGRESS_VIDEO_MS for a Cast with no video, and says so", () => {
    vi.useFakeTimers();
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    ingressWithSound(room);
    expect(s.videoOnAir()).toBe(true);
    const heard = vi.fn();
    s.subscribe(heard);
    vi.advanceTimersByTime(INGRESS_VIDEO_MS - 1);
    expect([s.videoOnAir(), heard.mock.calls.length]).toEqual([true, 0]);
    vi.advanceTimersByTime(1);
    expect([s.onAir(), s.videoOnAir(), heard.mock.calls.length]).toEqual([true, false, 1]);
  });

  it("waits for no video of a streamer who publishes a microphone and no camera", () => {
    const room = standInRoom();
    const microphone: Pub = { source: "microphone", kind: "audio", trackSid: "TR_a", isMuted: false, track: {} };
    room.remoteParticipants.set("s", { identity: "stream:place:access:uuid", kind: 0, trackPublications: new Map([["a", microphone]]) });
    const s = sessionOf(room as unknown as Room, LK);
    expect([s.onAir(), s.videoOnAir()]).toEqual([true, false]);
  });

  it("lists local and remote tracks with their source, mute and identity, skipping unsubscribed ones", () => {
    const room = standInRoom();
    const track = { attachedElements: [] };
    room.localParticipant.trackPublications.set("a", { source: "camera", trackSid: "TR_a", isMuted: false, track });
    room.remoteParticipants.set("w", {
      identity: "0xabc",
      trackPublications: new Map([
        ["b", { source: "microphone", trackSid: "TR_b", isMuted: true, track }],
        ["c", { source: "camera", trackSid: "TR_c", isMuted: false, track: undefined }],
      ]),
    });
    const s = sessionOf(room as unknown as Room, LK);
    expect(s.tracks().map(({ key, source, muted, local }) => ({ key, source, muted, local }))).toEqual([
      { key: "stream:p:1/TR_a", source: "camera", muted: false, local: true },
      { key: "0xabc/TR_b", source: "microphone", muted: true, local: false },
    ]);
    expect(s.participantCount()).toBe(2);
    expect(s.isPublishing("camera")).toBe(true);
    expect(s.isPublishing("screen_share")).toBe(false);
  });

  it("has a video on air while another participant has an unmuted one, subscribed or not", () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const pub: Pub = { source: "screen_share", kind: "video", trackSid: "TR_v", isMuted: true, track: undefined };
    room.remoteParticipants.set("s", { identity: "stream:place:uuid", trackPublications: new Map([["v", pub], ["a", { ...pub, kind: "audio", isMuted: false }]]) });
    expect(s.videoOnAir()).toBe(false);
    pub.isMuted = false;
    expect(s.videoOnAir()).toBe(true);
  });

  it("says a track has a picture once an element it is attached to shows a frame, tells its listeners immediately and on resize, and detaches listeners cleanly", () => {
    const room = standInRoom();
    const { track } = remoteCamera(room);
    const s = sessionOf(room as unknown as Room, LK);
    const on = vi.fn();
    room.emit("trackSubscribed", { on });
    const listener = vi.fn();
    s.subscribe(listener);
    const element = { videoWidth: 0, readyState: 0, addEventListener: vi.fn(), removeEventListener: vi.fn() };
    track.attachedElements.push(element);
    const onAttach = on.mock.calls.find(([ev]) => ev === "elementAttached")![1];
    const onDetach = on.mock.calls.find(([ev]) => ev === "elementDetached")![1];
    onAttach(element);
    expect(listener).toHaveBeenCalledTimes(1);
    expect(s.tracks()[0]!.picture).toBe(false);

    element.videoWidth = 640;
    element.readyState = 1;
    element.addEventListener.mock.calls.find(([event]) => event === "loadedmetadata")![1]();
    expect(listener).toHaveBeenCalledTimes(2);
    expect(s.tracks()[0]!.picture).toBe(false);

    element.readyState = 2;
    element.addEventListener.mock.calls.find(([event]) => event === "loadeddata")![1]();
    expect(listener).toHaveBeenCalledTimes(3);
    expect(s.tracks()[0]!.picture).toBe(true);

    element.addEventListener.mock.calls.find(([event]) => event === "resize")![1]();
    expect(listener).toHaveBeenCalledTimes(4);

    onDetach(element);
    const removed = element.removeEventListener.mock.calls.map(([event]) => event);
    expect(removed).toEqual(["playing", "loadeddata", "loadedmetadata", "resize"]);
  });

  it("names the codec of a video that the server refused for it, while the video is on air with no track", () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const listener = vi.fn();
    s.subscribe(listener);
    const pub: Pub = { source: "camera", kind: "video", mimeType: "video/H264", trackSid: "TR_v", isMuted: false, track: undefined };
    const ingress = { identity: "uuid-streamer", trackPublications: new Map([["TR_v", pub]]) };
    room.remoteParticipants.set("i", ingress);
    room.emit("trackSubscriptionFailed", "TR_v", ingress, SubscriptionError.SE_TRACK_NOTFOUND);
    expect(s.undecodable()).toBeNull();
    room.emit("trackSubscriptionFailed", "TR_v", ingress, SubscriptionError.SE_CODEC_UNSUPPORTED);
    expect(s.undecodable()).toBe("video/H264");
    expect(listener).toHaveBeenCalledTimes(2);

    // The refused track still comes, and goes at once: only the status change tells it is gone.
    pub.track = {};
    expect(s.undecodable()).toBeNull();
    pub.track = undefined;
    room.emit("trackSubscriptionStatusChanged");
    expect(listener).toHaveBeenCalledTimes(3);
    expect(s.undecodable()).toBe("video/H264");
    pub.isMuted = true;
    expect(s.undecodable()).toBeNull();
  });

  it("is already disconnected when its listeners hear the room close, and a later leave does not call the room", async () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const seen: boolean[] = [];
    s.subscribe(() => seen.push(s.disconnected()));
    room.emit("connectionStateChanged", "disconnected");
    room.emit("disconnected");
    expect(seen).toEqual([true]);
    await s.disconnect();
    expect(room.disconnect).not.toHaveBeenCalled();
  });

  it("tells of a lost room one time, also of a room that was gone before it listened", () => {
    for (const early of [true, false]) {
      const room = standInRoom();
      const s = sessionOf(room as unknown as Room, LK);
      const end = () => {
        room.emit("connectionStateChanged", "disconnected");
        room.emit("disconnected", DisconnectReason.PARTICIPANT_REMOVED);
      };
      const onLost = vi.fn();
      if (early) end();
      const stop = onRoomLost(s, onLost);
      room.emit("participantConnected");
      expect(onLost).toHaveBeenCalledTimes(early ? 1 : 0);
      if (!early) end();
      room.emit("participantConnected");
      expect(onLost.mock.calls).toEqual([["removed"]]);
      stop();
    }
  });

  it("classifies server disconnect reasons distinctly from a lost connection when its listeners hear the room close", () => {
    const reasons: ReadonlyArray<readonly [DisconnectReason | undefined, RoomLoss]> = [
      [undefined, "network"],
      [DisconnectReason.CLIENT_INITIATED, "network"],
      [DisconnectReason.SERVER_SHUTDOWN, "network"],
      [DisconnectReason.DUPLICATE_IDENTITY, "duplicate"],
      [DisconnectReason.PARTICIPANT_REMOVED, "removed"],
      [DisconnectReason.ROOM_DELETED, "ended"],
      [DisconnectReason.ROOM_CLOSED, "ended"],
    ];
    for (const [reason, expected] of reasons) {
      const room = standInRoom();
      const s = sessionOf(room as unknown as Room, LK);
      const seen: Array<[boolean, RoomLoss]> = [];
      s.subscribe(() => seen.push([s.disconnected(), s.lossReason()]));
      room.emit("connectionStateChanged", "disconnected");
      room.emit("disconnected", reason);
      expect(seen).toEqual([[true, expected]]);
    }
  });

});

/** A remote microphone attached to one audio element. */
function remoteMicrophone(room: ReturnType<typeof standInRoom>) {
  const element = { paused: true, addEventListener: vi.fn() };
  const track = { attachedElements: [element], on: vi.fn() };
  const pub: Pub = { source: "microphone", kind: "audio", trackSid: "TR_a", isMuted: false, track };
  room.remoteParticipants.set("s", { identity: "stream:place:uuid", trackPublications: new Map([["a", pub]]) });
  return { element, track };
}

describe("sessionOf audio", () => {
  it("reports blocked audio while an audio element is paused, and unblocks it on request", async () => {
    const room = standInRoom();
    room.canPlaybackAudio = false;
    remoteMicrophone(room);
    const s = sessionOf(room as unknown as Room, LK);
    const listener = vi.fn();
    s.subscribe(listener);
    expect(s.canPlaybackAudio()).toBe(false);
    await s.startAudio();
    expect(s.canPlaybackAudio()).toBe(true);
    expect(listener).toHaveBeenCalled();
  });

  it("follows the audio elements, not the room, and tells its listeners when one starts to play", () => {
    const room = standInRoom();
    room.canPlaybackAudio = false;
    const s = sessionOf(room as unknown as Room, LK);
    expect(s.canPlaybackAudio()).toBe(true);

    const { element, track } = remoteMicrophone(room);
    room.emit("trackSubscribed", track);
    expect(track.on.mock.calls[0]![0]).toBe("elementAttached");
    track.on.mock.calls[0]![1](element);
    expect(s.canPlaybackAudio()).toBe(false);

    const listener = vi.fn();
    s.subscribe(listener);
    element.paused = false;
    expect(element.addEventListener.mock.calls[0]![0]).toBe("playing");
    element.addEventListener.mock.calls[0]![1]();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(s.canPlaybackAudio()).toBe(true);
  });
});

describe("sessionOf", () => {

  it("answers false for a cancelled screen picker and true once a share publishes", async () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    room.localParticipant.createScreenTracks.mockRejectedValueOnce(new Error("NotAllowedError"));
    expect(await s.setScreenShare(true)).toBe(false);
    const screenTrack = { stop: vi.fn() };
    room.localParticipant.createScreenTracks.mockResolvedValueOnce([screenTrack]);
    room.localParticipant.publishTrack.mockResolvedValueOnce({ track: screenTrack });
    expect(await s.setScreenShare(true)).toBe(true);
    expect(room.localParticipant.publishTrack).toHaveBeenCalledWith(screenTrack);
    room.localParticipant.setScreenShareEnabled.mockResolvedValueOnce(undefined);
    expect(await s.setScreenShare(false)).toBe(true);
  });

  it("stops captured tracks when leaving while picker capture or publishTrack is pending", async () => {
    // 1. Leave while createScreenTracks is pending: captured tracks stop immediately on resolve, never published.
    const pickerRoom = standInRoom();
    let resolvePicker!: (tracks: Array<{ stop: ReturnType<typeof vi.fn> }>) => void;
    pickerRoom.localParticipant.createScreenTracks.mockImplementationOnce(
      () => new Promise((resolve) => (resolvePicker = resolve)),
    );
    const sPicker = sessionOf(pickerRoom as unknown as Room, LK);
    const sharing = sPicker.setScreenShare(true);
    await sPicker.disconnect();
    const lateVideo = { stop: vi.fn() };
    const lateAudio = { stop: vi.fn() };
    resolvePicker([lateVideo, lateAudio]);
    expect(await sharing).toBe(false);
    expect(lateVideo.stop).toHaveBeenCalledTimes(1);
    expect(lateAudio.stop).toHaveBeenCalledTimes(1);
    expect(pickerRoom.localParticipant.publishTrack).not.toHaveBeenCalled();

    // 2. Leave while publishTrack is pending: captured track stops synchronously during disconnect().
    const publishRoom = standInRoom();
    const captured = { stop: vi.fn() };
    publishRoom.localParticipant.createScreenTracks.mockResolvedValueOnce([captured]);
    let resolvePublish!: (pub: { track: typeof captured }) => void;
    publishRoom.localParticipant.publishTrack.mockImplementationOnce(
      () => new Promise((resolve) => (resolvePublish = resolve)),
    );
    const sPublish = sessionOf(publishRoom as unknown as Room, LK);
    const publishing = sPublish.setScreenShare(true);
    await vi.waitFor(() => expect(publishRoom.localParticipant.publishTrack).toHaveBeenCalledTimes(1));

    await sPublish.disconnect();
    // Stopped synchronously during disconnect() while publishTrack is still unresolved.
    const capturedTrackStoppedWhilePublishPending = captured.stop.mock.calls.length === 1;
    expect(capturedTrackStoppedWhilePublishPending).toBe(true);

    resolvePublish({ track: captured });
    expect(await publishing).toBe(false);
  });

  it("retains local track ownership across reconnect, avoids duplicate capture, and cancels pending capture on disable", async () => {
    // 1. Leave during reconnect after LiveKit cleared trackPublications: owned screen & camera tracks still stop synchronously.
    const reconnectRoom = standInRoom();
    const camTrack = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    const screenTrack = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    reconnectRoom.localParticipant.createTracks.mockResolvedValueOnce([camTrack]);
    reconnectRoom.localParticipant.createScreenTracks.mockResolvedValueOnce([screenTrack]);
    reconnectRoom.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "camera", track: camTrack })
      .mockResolvedValueOnce({ source: "screen_share", track: screenTrack });
    reconnectRoom.disconnect.mockImplementation(() => new Promise<void>(() => {}));

    const s1 = sessionOf(reconnectRoom as unknown as Room, LK);
    await s1.setCamera(true);
    await s1.setScreenShare(true);

    // Simulate LiveKit full reconnect: state enters reconnecting, publications temporarily unpublished & cleared.
    reconnectRoom.emit("connectionStateChanged", "reconnecting");
    reconnectRoom.emit("localTrackUnpublished", { source: "camera", track: camTrack });
    reconnectRoom.emit("localTrackUnpublished", { source: "screen_share", track: screenTrack });
    reconnectRoom.localParticipant.trackPublications.clear();

    void s1.disconnect();
    expect(camTrack.stop).toHaveBeenCalledTimes(1);
    expect(screenTrack.stop).toHaveBeenCalledTimes(1);

    // 2. Enabling mic/cam during reconnect while trackPublications is empty delegates to set*Enabled(true) instead of createTracks.
    const dupRoom = standInRoom();
    const micTrack = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    const camTrack2 = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    dupRoom.localParticipant.createTracks
      .mockResolvedValueOnce([micTrack])
      .mockResolvedValueOnce([camTrack2]);
    dupRoom.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "microphone", track: micTrack })
      .mockResolvedValueOnce({ source: "camera", track: camTrack2 });
    dupRoom.localParticipant.setMicrophoneEnabled.mockResolvedValue({ source: "microphone", track: micTrack });
    dupRoom.localParticipant.setCameraEnabled.mockResolvedValue({ source: "camera", track: camTrack2 });

    const s2 = sessionOf(dupRoom as unknown as Room, LK);
    await s2.setMicrophone(true);
    await s2.setCamera(true);
    expect(dupRoom.localParticipant.createTracks).toHaveBeenCalledTimes(2);

    dupRoom.emit("connectionStateChanged", "reconnecting");
    dupRoom.emit("localTrackUnpublished", { source: "microphone", track: micTrack });
    dupRoom.emit("localTrackUnpublished", { source: "camera", track: camTrack2 });
    dupRoom.localParticipant.trackPublications.clear();

    await s2.setMicrophone(true);
    await s2.setCamera(true);
    expect(dupRoom.localParticipant.createTracks).toHaveBeenCalledTimes(2);
    expect(dupRoom.localParticipant.setMicrophoneEnabled).toHaveBeenCalledWith(true);
    expect(dupRoom.localParticipant.setCameraEnabled).toHaveBeenCalledWith(true);

    // 3. setScreenShare(false) while setScreenShare(true) awaits picker stops captured track and never publishes.
    const cancelRoom = standInRoom();
    let resolvePicker!: (tracks: Array<{ stop: ReturnType<typeof vi.fn> }>) => void;
    cancelRoom.localParticipant.createScreenTracks.mockImplementationOnce(
      () => new Promise((resolve) => (resolvePicker = resolve)),
    );
    const s3 = sessionOf(cancelRoom as unknown as Room, LK);
    const enabling = s3.setScreenShare(true);
    const disabling = s3.setScreenShare(false);
    const lateTrack = { stop: vi.fn() };
    resolvePicker([lateTrack]);
    expect(await enabling).toBe(false);
    expect(await disabling).toBe(true);
    expect(lateTrack.stop).toHaveBeenCalledTimes(1);
    expect(cancelRoom.localParticipant.publishTrack).not.toHaveBeenCalled();

    // 4. setScreenShare(false) synchronously stops both screen video and screen audio even while
    //    setScreenShareEnabled(false) is stalled or rejects.
    const stopRoom = standInRoom();
    const screenVideo = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    const screenAudio = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    stopRoom.localParticipant.createScreenTracks.mockResolvedValueOnce([screenVideo, screenAudio]);
    stopRoom.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "screen_share", track: screenVideo })
      .mockResolvedValueOnce({ source: "screen_share_audio", track: screenAudio });
    let rejectDisable!: (err: Error) => void;
    stopRoom.localParticipant.setScreenShareEnabled.mockImplementationOnce(
      () => new Promise((_, reject) => (rejectDisable = reject)),
    );
    const s4 = sessionOf(stopRoom as unknown as Room, LK);
    expect(await s4.setScreenShare(true)).toBe(true);

    const stopping = s4.setScreenShare(false);
    // Both video and audio tracks stopped synchronously before setScreenShareEnabled(false) settles.
    expect(screenVideo.stop).toHaveBeenCalledTimes(1);
    expect(screenAudio.stop).toHaveBeenCalledTimes(1);
    rejectDisable(new Error("reconnecting"));
    expect(await stopping).toBe(false);

    // 5. Enabling mic/cam during reconnect when old owned tracks already transitioned to `ended`
    //    and trackPublications is empty still delegates to set*Enabled(true) without createTracks.
    const endedRoom = standInRoom();
    const endedMic = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    const endedCam = { stop: vi.fn(), mediaStreamTrack: { readyState: "live" } };
    endedRoom.localParticipant.createTracks
      .mockResolvedValueOnce([endedMic])
      .mockResolvedValueOnce([endedCam]);
    endedRoom.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "microphone", track: endedMic })
      .mockResolvedValueOnce({ source: "camera", track: endedCam });
    endedRoom.localParticipant.setMicrophoneEnabled.mockResolvedValue({ source: "microphone", track: endedMic });
    endedRoom.localParticipant.setCameraEnabled.mockResolvedValue({ source: "camera", track: endedCam });
    const s5 = sessionOf(endedRoom as unknown as Room, LK);
    await s5.setMicrophone(true);
    await s5.setCamera(true);
    expect(endedRoom.localParticipant.createTracks).toHaveBeenCalledTimes(2);

    endedRoom.emit("connectionStateChanged", "reconnecting");
    endedMic.mediaStreamTrack.readyState = "ended";
    endedCam.mediaStreamTrack.readyState = "ended";
    endedRoom.localParticipant.trackPublications.clear();

    await s5.setMicrophone(true);
    await s5.setCamera(true);
    expect(endedRoom.localParticipant.createTracks).toHaveBeenCalledTimes(2);
    expect(endedRoom.localParticipant.setMicrophoneEnabled).toHaveBeenCalledWith(true);
    expect(endedRoom.localParticipant.setCameraEnabled).toHaveBeenCalledWith(true);

    // Also after returning to connected with ended owned tracks and empty publications (e.g. post-mute/reconnect).
    endedRoom.emit("connectionStateChanged", "connected");
    await s5.setMicrophone(true);
    await s5.setCamera(true);
    expect(endedRoom.localParticipant.createTracks).toHaveBeenCalledTimes(2);
    expect(endedRoom.localParticipant.setMicrophoneEnabled).toHaveBeenCalledTimes(2);
    expect(endedRoom.localParticipant.setCameraEnabled).toHaveBeenCalledTimes(2);
  });

  it("owns and synchronously stops brand-new captures started while reconnecting on disable or disconnect", async () => {
    // 1. Disable while publishTrack is blocked on reconnect stops screen share, camera, and microphone immediately.
    const r1 = standInRoom();
    const s1 = sessionOf(r1 as unknown as Room, LK);
    r1.emit("connectionStateChanged", "reconnecting");
    const stopScreenVideo = vi.fn();
    const stopScreenAudio = vi.fn();
    const stopCam = vi.fn();
    const stopMic = vi.fn();
    r1.localParticipant.createScreenTracks.mockResolvedValue([
      { source: "screen_share", stop: stopScreenVideo },
      { source: "screen_share_audio", stop: stopScreenAudio },
    ]);
    r1.localParticipant.createTracks.mockImplementation(async (opts: { audio?: boolean; video?: boolean }) =>
      opts.video ? [{ source: "camera", stop: stopCam }] : [{ source: "microphone", stop: stopMic }],
    );
    r1.localParticipant.publishTrack.mockImplementation(() => new Promise(() => {}));

    const pScreen = s1.setScreenShare(true);
    const pCam = s1.setCamera(true);
    const pMic = s1.setMicrophone(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(r1.localParticipant.publishTrack).toHaveBeenCalledTimes(4);
    expect(r1.localParticipant.setScreenShareEnabled).not.toHaveBeenCalled();
    expect(r1.localParticipant.setCameraEnabled).not.toHaveBeenCalled();
    expect(r1.localParticipant.setMicrophoneEnabled).not.toHaveBeenCalled();

    void s1.setScreenShare(false);
    void s1.setCamera(false);
    void s1.setMicrophone(false);
    expect(stopScreenVideo).toHaveBeenCalledTimes(1);
    expect(stopScreenAudio).toHaveBeenCalledTimes(1);
    expect(stopCam).toHaveBeenCalledTimes(1);
    expect(stopMic).toHaveBeenCalledTimes(1);
    void pScreen;
    void pCam;
    void pMic;

    // 2. Disconnecting while publishTrack is blocked on reconnect stops all newly created captures immediately.
    const r2 = standInRoom();
    const s2 = sessionOf(r2 as unknown as Room, LK);
    r2.emit("connectionStateChanged", "reconnecting");
    const stopScreen2 = vi.fn();
    const stopCam2 = vi.fn();
    const stopMic2 = vi.fn();
    r2.localParticipant.createScreenTracks.mockResolvedValue([{ source: "screen_share", stop: stopScreen2 }]);
    r2.localParticipant.createTracks.mockImplementation(async (opts: { audio?: boolean; video?: boolean }) =>
      opts.video ? [{ source: "camera", stop: stopCam2 }] : [{ source: "microphone", stop: stopMic2 }],
    );
    r2.localParticipant.publishTrack.mockImplementation(() => new Promise(() => {}));
    r2.disconnect.mockImplementation(() => new Promise<void>(() => {}));

    void s2.setScreenShare(true);
    void s2.setCamera(true);
    void s2.setMicrophone(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(r2.localParticipant.publishTrack).toHaveBeenCalledTimes(3);

    void s2.disconnect();
    expect(stopScreen2).toHaveBeenCalledTimes(1);
    expect(stopCam2).toHaveBeenCalledTimes(1);
    expect(stopMic2).toHaveBeenCalledTimes(1);
  });

  it("stops a camera restarted by LiveKit republish after disable during reconnect, and prunes ended browser-stopped screen shares", async () => {
    // 1. Existing camera disabled during reconnect while publication is temporarily removed;
    // LiveKit republishes a restarted camera track -> must be stopped immediately on publish AND on disconnect.
    const r1 = standInRoom();
    const s1 = sessionOf(r1 as unknown as Room, LK);
    const initialCam = { source: "camera", stop: vi.fn(), mute: vi.fn().mockResolvedValue(undefined) };
    r1.localParticipant.createTracks.mockResolvedValueOnce([initialCam]);
    r1.localParticipant.publishTrack.mockResolvedValueOnce({ source: "camera", track: initialCam });
    await s1.setCamera(true);
    r1.emit("connectionStateChanged", "reconnecting");
    r1.localParticipant.trackPublications.clear();
    r1.emit("localTrackUnpublished", { source: "camera", track: initialCam });
    r1.localParticipant.setCameraEnabled.mockImplementationOnce(() => new Promise(() => {}));

    void s1.setCamera(false);
    expect(initialCam.stop).toHaveBeenCalledTimes(1);
    expect(initialCam.mute).toHaveBeenCalledTimes(1);

    // Simulate LiveKit republishing a freshly restarted camera track while disable is still queued.
    const restartedCam = { source: "camera", stop: vi.fn() };
    const restartedPub = { source: "camera", track: restartedCam, mute: vi.fn().mockResolvedValue(undefined) };
    r1.emit("localTrackPublished", restartedPub);
    expect(restartedCam.stop).toHaveBeenCalledTimes(1);
    expect(restartedPub.mute).toHaveBeenCalledTimes(1);

    // Disconnect still stops retained camera ownership too.
    r1.disconnect.mockImplementation(() => new Promise<void>(() => {}));
    void s1.disconnect();
    expect(initialCam.stop).toHaveBeenCalledTimes(2);

    // 2. Screen share ended via the browser's own "Stop sharing" bar during reconnect
    // leaves an ended track; next share during reconnect must use createScreenTracks (owned immediately).
    const r2 = standInRoom();
    const s2 = sessionOf(r2 as unknown as Room, LK);
    const oldScreen = { source: "screen_share", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    r2.localParticipant.createScreenTracks.mockResolvedValueOnce([oldScreen]);
    r2.localParticipant.publishTrack.mockResolvedValueOnce({ source: "screen_share", track: oldScreen });
    await s2.setScreenShare(true);
    r2.emit("connectionStateChanged", "reconnecting");
    oldScreen.mediaStreamTrack.readyState = "ended";
    r2.localParticipant.trackPublications.clear();
    r2.emit("localTrackUnpublished", { source: "screen_share", track: oldScreen });

    const freshScreen = { source: "screen_share", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    r2.localParticipant.createScreenTracks.mockResolvedValueOnce([freshScreen]);
    r2.localParticipant.publishTrack.mockImplementationOnce(() => new Promise(() => {}));

    void s2.setScreenShare(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(r2.localParticipant.createScreenTracks).toHaveBeenCalledTimes(2);
    expect(r2.localParticipant.setScreenShareEnabled).not.toHaveBeenCalled();

    void s2.setScreenShare(false);
    expect(freshScreen.stop).toHaveBeenCalledTimes(1);
  });

  it("stops leftover screen audio and keeps fresh display capture session-owned when only display video ended during reconnect", async () => {
    const r = standInRoom();
    const s = sessionOf(r as unknown as Room, LK);
    const oldVideo = { source: "screen_share", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    const oldAudio = { source: "screen_share_audio", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    r.localParticipant.createScreenTracks.mockResolvedValueOnce([oldVideo, oldAudio]);
    r.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "screen_share", track: oldVideo })
      .mockResolvedValueOnce({ source: "screen_share_audio", track: oldAudio });
    await s.setScreenShare(true);

    r.emit("connectionStateChanged", "reconnecting");
    oldVideo.mediaStreamTrack.readyState = "ended";
    r.localParticipant.trackPublications.clear();
    r.emit("localTrackUnpublished", { source: "screen_share", track: oldVideo });

    const newVideo = { source: "screen_share", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    const newAudio = { source: "screen_share_audio", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    r.localParticipant.createScreenTracks.mockResolvedValueOnce([newVideo, newAudio]);
    r.localParticipant.publishTrack.mockImplementation(() => new Promise(() => {}));

    void s.setScreenShare(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(oldAudio.stop).toHaveBeenCalledTimes(1);
    expect(r.localParticipant.createScreenTracks).toHaveBeenCalledTimes(2);
    expect(r.localParticipant.setScreenShareEnabled).not.toHaveBeenCalled();

    void s.setScreenShare(false);
    expect(newVideo.stop).toHaveBeenCalledTimes(1);
    expect(newAudio.stop).toHaveBeenCalledTimes(1);
  });

  it("is reconnecting while LiveKit restores the signal or the connection, and while the server lost this page's media", () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const seen: Array<string | null> = [];
    s.subscribe(() => seen.push(s.reconnecting()));
    for (const state of ["signalReconnecting", "connected", "reconnecting", "connected"]) {
      room.emit("connectionStateChanged", state);
    }
    room.localParticipant.connectionQuality = "lost";
    room.emit("connectionQualityChanged", "lost", room.localParticipant);
    expect(seen).toEqual(["signal", null, "all", null, "all"]);
  });

  it("does not tell its listeners of the connection quality of another participant", () => {
    const room = standInRoom();
    const other = { identity: "watch:room:uuid", trackPublications: new Map<string, Pub>() };
    room.remoteParticipants.set("w", other);
    const s = sessionOf(room as unknown as Room, LK);
    const listener = vi.fn();
    s.subscribe(listener);
    room.emit("connectionQualityChanged", "poor", other);
    expect(listener).not.toHaveBeenCalled();
    room.emit("connectionQualityChanged", "poor", room.localParticipant);
    expect(listener).toHaveBeenCalledTimes(1);
  });

  it("calls a remote track stalled when its media stops for STALL_MS, and fresh when it advances again", async () => {
    vi.useFakeTimers();
    const room = standInRoom();
    const media = remoteCamera(room);
    const s = sessionOf(room as unknown as Room, LK);
    const listener = vi.fn();
    s.subscribe(listener);
    const stalled = () => s.tracks()[0]!.stalled;

    await vi.advanceTimersByTimeAsync(STALL_MS);
    expect(stalled()).toBe(false);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(stalled()).toBe(true);
    expect(listener).toHaveBeenCalledTimes(1);

    media.frames = 30;
    await vi.advanceTimersByTimeAsync(2_000);
    expect(stalled()).toBe(false);
    expect(listener).toHaveBeenCalledTimes(2);
    await s.disconnect();
  });

  it("reads a stats report with no frame or packet count as no report, and still samples the other tracks", async () => {
    vi.useFakeTimers();
    const room = standInRoom();
    const bare = { attachedElements: [], getRTCStatsReport: async () => new Map([["in", { type: "inbound-rtp" }]]) };
    const pub: Pub = { source: "microphone", kind: "audio", trackSid: "TR_a", isMuted: false, isEnabled: true, track: bare };
    room.remoteParticipants.set("a", { identity: "stream:place:other", trackPublications: new Map([["a", pub]]) });
    remoteCamera(room);
    const s = sessionOf(room as unknown as Room, LK);
    await vi.advanceTimersByTimeAsync(STALL_MS + 2_000);
    expect(s.tracks().map((t) => [t.source, t.stalled])).toEqual([["microphone", false], ["camera", true]]);
    await s.disconnect();
  });

  it("never calls a muted track, or one the page switched off, stalled", async () => {
    vi.useFakeTimers();
    for (const pub of [{ isMuted: true }, { isEnabled: false }]) {
      const room = standInRoom();
      remoteCamera(room, pub);
      const s = sessionOf(room as unknown as Room, LK);
      await vi.advanceTimersByTimeAsync(STALL_MS * 3);
      expect(s.tracks()[0]!.stalled).toBe(false);
      await s.disconnect();
    }
  });

  it("ends a reconnection that lasts its limit, and not one that ends before", async () => {
    vi.useFakeTimers();
    for (const limit of [undefined, RECONNECT_LIMIT_MS.streamer]) {
      const ms = limit ?? RECONNECT_LIMIT_MS.watcher;
      const room = standInRoom();
      sessionOf(room as unknown as Room, LK, limit);
      room.emit("connectionStateChanged", "signalReconnecting");
      await vi.advanceTimersByTimeAsync(ms - 1);
      room.emit("connectionStateChanged", "connected");
      await vi.advanceTimersByTimeAsync(ms);
      expect(room.disconnect).not.toHaveBeenCalled();

      room.emit("connectionStateChanged", "signalReconnecting");
      await vi.advanceTimersByTimeAsync(ms / 2);
      room.emit("connectionStateChanged", "reconnecting");
      await vi.advanceTimersByTimeAsync(ms / 2);
      expect(room.disconnect).toHaveBeenCalledTimes(1);
    }
  });

  it("settles disconnected and exits leave even when room.disconnect() never resolves", async () => {
    vi.useFakeTimers();
    const hungRoom = standInRoom();
    hungRoom.disconnect.mockImplementation(() => new Promise<void>(() => {}));
    const s1 = sessionOf(hungRoom as unknown as Room, LK, 5_000);
    hungRoom.emit("connectionStateChanged", "reconnecting");
    await vi.advanceTimersByTimeAsync(5_000);
    expect(s1.disconnected()).toBe(true);
    expect(hungRoom.disconnect).toHaveBeenCalledTimes(1);
    // A late LiveKit `connected` event while disconnect is still pending must not revive the session.
    hungRoom.emit("connectionStateChanged", "connected");
    expect(s1.disconnected()).toBe(true);
    expect(s1.reconnecting()).toBeNull();
    const lateLost = vi.fn();
    onRoomLost(s1, lateLost);
    expect(lateLost).toHaveBeenCalledTimes(1);

    const hungLeave = standInRoom();
    const stopCam = vi.fn();
    hungLeave.localParticipant.trackPublications.set("cam", {
      trackSid: "cam",
      source: "camera",
      kind: "video",
      isMuted: false,
      isEnabled: true,
      track: { stop: stopCam },
    });
    hungLeave.disconnect.mockImplementation(() => new Promise<void>(() => {}));
    const s2 = sessionOf(hungLeave as unknown as Room, LK);
    let left = false;
    const leaving = s2.disconnect().then(() => {
      left = true;
    });
    expect(s2.disconnected()).toBe(true);
    expect(stopCam).toHaveBeenCalledTimes(1);
    // A late local track published after local disconnect must also be stopped immediately.
    const stopLateScreen = vi.fn();
    hungLeave.emit("localTrackPublished", { track: { stop: stopLateScreen } });
    expect(stopLateScreen).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2_000);
    await leaving;
    expect(left).toBe(true);
    expect(hungLeave.disconnect).toHaveBeenCalledTimes(1);
  });

  it("unpublishes and stops fulfilled tracks when a multi-track publishTrack partially fails or is superseded", async () => {
    // 1. Partial failure: video publishes, audio rejects -> video is unpublished and both tracks stop.
    const r1 = standInRoom();
    const videoTrack = { source: "screen_share", stop: vi.fn() };
    const audioTrack = { source: "screen_share_audio", stop: vi.fn() };
    r1.localParticipant.createScreenTracks.mockResolvedValueOnce([videoTrack, audioTrack]);
    r1.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "screen_share", track: videoTrack })
      .mockRejectedValueOnce(new Error("audio publish failed"));
    const s1 = sessionOf(r1 as unknown as Room, LK);
    expect(await s1.setScreenShare(true)).toBe(false);
    expect(r1.localParticipant.unpublishTrack).toHaveBeenCalledWith(videoTrack, true);
    expect(videoTrack.stop).toHaveBeenCalled();
    expect(audioTrack.stop).toHaveBeenCalled();

    // 2. Partial failure on camera rethrows the first rejection after unpublishing fulfilled track.
    const r2 = standInRoom();
    const t1 = { source: "camera", stop: vi.fn() };
    const t2 = { source: "camera", stop: vi.fn() };
    r2.localParticipant.createTracks.mockResolvedValueOnce([t1, t2]);
    r2.localParticipant.publishTrack
      .mockResolvedValueOnce({ source: "camera", track: t1 })
      .mockRejectedValueOnce(new Error("boom"));
    const s2 = sessionOf(r2 as unknown as Room, LK);
    await expect(s2.setCamera(true)).rejects.toThrow("boom");
    expect(r2.localParticipant.unpublishTrack).toHaveBeenCalledWith(t1, true);
    expect(t1.stop).toHaveBeenCalled();
    expect(t2.stop).toHaveBeenCalled();

    // 3. Superseded by disable while publishTrack is pending (still open) -> unpublishes fulfilled track.
    const r3 = standInRoom();
    const screen = { source: "screen_share", stop: vi.fn() };
    r3.localParticipant.createScreenTracks.mockResolvedValueOnce([screen]);
    let resolvePublish!: (pub: { source: string; track: typeof screen }) => void;
    r3.localParticipant.publishTrack.mockImplementationOnce(
      () => new Promise((resolve) => (resolvePublish = resolve)),
    );
    const s3 = sessionOf(r3 as unknown as Room, LK);
    const enabling = s3.setScreenShare(true);
    await vi.waitFor(() => expect(r3.localParticipant.publishTrack).toHaveBeenCalledTimes(1));
    const disabling = s3.setScreenShare(false);
    resolvePublish({ source: "screen_share", track: screen });
    expect(await enabling).toBe(false);
    await disabling;
    expect(r3.localParticipant.unpublishTrack).toHaveBeenCalledWith(screen, true);
    expect(screen.stop).toHaveBeenCalled();
  });

  it("prevents overlapping stats polls, ignores late stats/ingress timers after disconnect, and runs disconnect cleanups", async () => {
    vi.useFakeTimers();
    const room = standInRoom();
    let resolveStats!: (stats: Map<string, { type: string; framesDecoded: number }>) => void;
    const getRTCStatsReport = vi.fn(
      () => new Promise<Map<string, { type: string; framesDecoded: number }>>((resolve) => (resolveStats = resolve)),
    );
    const track = { attachedElements: [], getRTCStatsReport };
    room.remoteParticipants.set("s", {
      identity: "stream:place:uuid",
      kind: ParticipantKind.INGRESS,
      trackPublications: new Map([
        ["a", { source: "microphone", kind: "audio", trackSid: "TR_a", isMuted: false, isEnabled: true, track }],
      ]),
    });
    const cleanup = vi.fn();
    const s = sessionOf(room as unknown as Room, LK, RECONNECT_LIMIT_MS.watcher, new Set([cleanup]));
    // Start the ingress video timer.
    expect(s.videoOnAir()).toBe(true);

    // Advance multiple sampler intervals while first getRTCStatsReport is still pending -> no overlapping polls.
    await vi.advanceTimersByTimeAsync(6_000);
    expect(getRTCStatsReport).toHaveBeenCalledTimes(1);

    const listener = vi.fn();
    s.subscribe(listener);
    await s.disconnect();
    expect(cleanup).toHaveBeenCalledTimes(1);
    listener.mockClear();

    // Resolving the in-flight stats poll and advancing past INGRESS_VIDEO_MS after disconnect must not notify.
    resolveStats(new Map([["in", { type: "inbound-rtp", framesDecoded: 0 }]]));
    await vi.advanceTimersByTimeAsync(INGRESS_VIDEO_MS + 10_000);
    expect(listener).not.toHaveBeenCalled();
  });

  it("stops disallowed republished tracks before notifying subscribers and reports ended tracks as not publishing", async () => {
    const room = standInRoom();
    const s = sessionOf(room as unknown as Room, LK);
    const initialCam = { source: "camera", mediaStreamTrack: { readyState: "live" }, stop: vi.fn() };
    room.localParticipant.createTracks.mockResolvedValueOnce([initialCam]);
    room.localParticipant.publishTrack.mockResolvedValueOnce({ source: "camera", track: initialCam });
    await s.setCamera(true);
    room.localParticipant.trackPublications.set("cam", {
      source: "camera",
      trackSid: "TR_c",
      isMuted: false,
      track: initialCam,
    });
    expect(s.isPublishing("camera")).toBe(true);

    // Locally ended track is not reported as publishing.
    initialCam.mediaStreamTrack.readyState = "ended";
    expect(s.isPublishing("camera")).toBe(false);

    // Disable camera, then simulate LiveKit republishing a live track: subscriber must see it already stopped.
    await s.setCamera(false);
    const restarted = {
      source: "camera",
      mediaStreamTrack: { readyState: "live" },
      stop: vi.fn(() => {
        restarted.mediaStreamTrack.readyState = "ended";
      }),
    };
    const restartedPub: Pub = { source: "camera", trackSid: "TR_c2", isMuted: false, track: restarted };
    room.localParticipant.trackPublications.set("cam", restartedPub);
    const observedPublishing: boolean[] = [];
    s.subscribe(() => observedPublishing.push(s.isPublishing("camera")));
    room.emit("localTrackPublished", restartedPub);
    expect(restarted.stop).toHaveBeenCalledTimes(1);
    expect(observedPublishing).toEqual([false]);
  });
});

describe("joinCast device failures and presenter cleanup", () => {
  it("fails when the only requested device rejects, succeeds when neither mic nor camera is requested, and cleans up claimPresenter on disconnect", async () => {
    let configureRoom: (room: ReturnType<typeof standInRoom>) => void = () => {};
    let lastRoom!: ReturnType<typeof standInRoom> & { connect: ReturnType<typeof vi.fn>; off: ReturnType<typeof vi.fn> };
    vi.doMock("livekit-client", () => ({
      DisconnectReason,
      SubscriptionError,
      ParticipantKind,
      RoomEvent: {
        ...RoomEvent,
        ParticipantMetadataChanged: "participantMetadataChanged",
        RoomMetadataChanged: "roomMetadataChanged",
        Reconnected: "reconnected",
      },
      Room: class {
        constructor() {
          const base = standInRoom();
          configureRoom(base);
          lastRoom = Object.assign(base, {
            connect: vi.fn(async () => {}),
            off: vi.fn(),
          });
          return lastRoom;
        }
      },
    }));

    const creds = { url: "wss://lk.test", token: "jwt", roomId: "room-1", identity: "Speaker" };
    try {
      // 1. Only microphone requested, and it rejects -> joinCast disconnects and throws the error.
      configureRoom = (room) => {
        room.localParticipant.createTracks.mockRejectedValueOnce(new DOMException("Permission denied", "NotAllowedError"));
      };
      await expect(joinCast(creds, { publish: { microphone: true, camera: false } })).rejects.toThrow("Permission denied");
      expect(lastRoom.disconnect).toHaveBeenCalledTimes(1);

      // 2. Neither microphone nor camera requested (screen-share-only cast) -> succeeds and cleans up presenter on disconnect.
      configureRoom = () => {};
      const session = await joinCast(creds, { publish: { microphone: false, camera: false } });
      expect(lastRoom.localParticipant.createTracks).not.toHaveBeenCalled();
      await session.disconnect();
      expect(lastRoom.off).toHaveBeenCalledWith("participantConnected", expect.any(Function));
      expect(lastRoom.off).toHaveBeenCalledWith("roomMetadataChanged", expect.any(Function));
      expect(lastRoom.off).toHaveBeenCalledWith("reconnected", expect.any(Function));
    } finally {
      vi.doUnmock("livekit-client");
    }
  });
});

describe("canDecode", () => {
  it("is true only for a codec this browser lists, in any letter case", () => {
    expect(canDecode("video/H264")).toBe(false);
    vi.stubGlobal("RTCRtpReceiver", { getCapabilities: () => ({ codecs: [{ mimeType: "video/VP8" }, { mimeType: "video/h264" }] }) });
    expect(canDecode("video/H264")).toBe(true);
    expect(canDecode("video/AV1")).toBe(false);
  });
});
