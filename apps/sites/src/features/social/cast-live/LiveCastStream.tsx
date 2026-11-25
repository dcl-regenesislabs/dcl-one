import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { getStreamInfo, getStreamerToken } from "@/data/lib/catalyst/cast";
import type { TrackContext } from "@/core/lib/telemetry/track";
import { usePageView } from "@/core/lib/telemetry/page-view";

import CastConsole, { type LiveBindings } from "../cast-stream/CastConsole";
import type {
  EndCastFn,
  GoLiveFn,
  RequestPermissionsFn,
  ResolveTokenFn,
  ShareScreenFn,
} from "../cast-stream/machine";
import { StreamerStage, useCastTracks } from "./CastStage";
import { CAST_STREAMER_TITLE, castPageView, type CastPageInfo } from "./page-view";
import { joinCast, onRoomLost, probeDevices, type CastSession, type Publish } from "./session";

/** The name a streamer who typed none is shown with. */
const DEFAULT_STREAMER_NAME = "Speaker";

/** A session's change feed as a binding: `onChange(session)` on every room event. */
function bindSession(session: CastSession | null, onChange: (s: CastSession) => void): () => void {
  return session ? session.subscribe(() => onChange(session)) : () => {};
}

/** `/cast/s/{streamingKey}`: publishes the camera, microphone and screen into the scene room. */
export default function LiveCastStream({
  trackCtx,
  streamingKey,
}: {
  trackCtx: TrackContext;
  streamingKey: string;
}) {
  const [session, setSession] = useState<CastSession | null>(null);
  const sessionRef = useRef<CastSession | null>(null);
  const devices = useRef<Publish>({ microphone: true, camera: true });
  const requestedRef = useRef<{ microphone?: boolean; camera?: boolean }>({});
  const [requested, setRequested] = useState<{ microphone?: boolean; camera?: boolean }>({});
  const pendingRef = useRef<{ microphone: boolean; camera: boolean }>({ microphone: false, camera: false });
  const [pending, setPending] = useState<{ microphone: boolean; camera: boolean }>({ microphone: false, camera: false });
  const tracks = useCastTracks(session);
  const [info, setInfo] = useState<CastPageInfo | null>(null);
  usePageView(castPageView(CAST_STREAMER_TITLE, info));

  const resolveToken = useCallback<ResolveTokenFn>(async ({ token, signal }) => {
    const streamInfo = await getStreamInfo(token, { signal });
    setInfo(streamInfo);
    return { info: streamInfo };
  }, []);

  useEffect(
    () => () => {
      const current = sessionRef.current;
      sessionRef.current = null;
      void current?.disconnect();
    },
    [],
  );

  /** Each device on its own: either one, or neither with a screen share, is enough to cast. */
  const requestPermissions = useCallback<RequestPermissionsFn>(async () => {
    devices.current = await probeDevices();
    const md = typeof navigator !== "undefined" ? navigator.mediaDevices : undefined;
    const canShare = typeof md?.getDisplayMedia === "function";
    return { granted: devices.current.microphone || devices.current.camera || canShare };
  }, []);

  const goLive = useCallback<GoLiveFn>(async ({ token, identity, signal }) => {
    const credentials = await getStreamerToken(token, identity.trim() || DEFAULT_STREAMER_NAME, {
      signal,
    });
    const next = await joinCast(credentials, { publish: devices.current, signal });
    if (signal?.aborted) {
      await next.disconnect();
      throw new DOMException("Join cancelled", "AbortError");
    }
    sessionRef.current = next;
    requestedRef.current = {
      microphone: next.isPublishing("microphone"),
      camera: next.isPublishing("camera"),
    };
    pendingRef.current = { microphone: false, camera: false };
    setRequested({ ...requestedRef.current });
    setPending({ microphone: false, camera: false });
    setSession(next);
    return credentials;
  }, []);

  const shareScreen = useCallback<ShareScreenFn>(async () => {
    const s = sessionRef.current;
    return { published: s ? await s.setScreenShare(true) : false };
  }, []);

  const endCast = useCallback<EndCastFn>(async () => {
    const s = sessionRef.current;
    sessionRef.current = null;
    await s?.disconnect();
  }, []);

  const stopShare = useCallback(() => {
    void sessionRef.current?.setScreenShare(false);
  }, []);

  const bindShareEnded = useCallback(
    (onEnded: () => void) => {
      let sharing = session?.isPublishing("screen_share") ?? false;
      return bindSession(session, (s) => {
        // LiveKit's full-reconnect republish temporarily unpublishes local tracks
        // without stopping capture; do not drop the Share screen button mid-reconnect.
        if (s.reconnecting() !== null) return;
        const now = s.isPublishing("screen_share");
        if (sharing && !now) onEnded();
        sharing = now;
      });
    },
    [session],
  );

  const bindConnectionLost = useCallback(
    (onLost: (removed: boolean) => void) => {
      if (!session) return () => {};
      return onRoomLost(session, (removed) => {
        // Our own leave clears the ref first; anything else is a lost room.
        if (sessionRef.current !== session) return;
        sessionRef.current = null;
        onLost(removed);
      });
    },
    [session],
  );

  const toggle = useCallback(async (source: "microphone" | "camera") => {
    const s = sessionRef.current;
    if (!s) return;
    const useRequested =
      (s.reconnecting() !== null || pendingRef.current[source]) && requestedRef.current[source] !== undefined;
    const currentOn = useRequested ? requestedRef.current[source]! : s.isPublishing(source);
    const nextOn = !currentOn;
    requestedRef.current = { ...requestedRef.current, [source]: nextOn };
    pendingRef.current = { ...pendingRef.current, [source]: true };
    setRequested({ ...requestedRef.current });
    setPending({ ...pendingRef.current });
    try {
      if (source === "microphone") await s.setMicrophone(nextOn);
      else await s.setCamera(nextOn);
      if (nextOn && s.reconnecting() === null && !s.isPublishing(source) && requestedRef.current[source] === true) {
        requestedRef.current = { ...requestedRef.current, [source]: false };
        setRequested({ ...requestedRef.current });
      }
    } catch {
      if (requestedRef.current[source] === nextOn) {
        requestedRef.current = { ...requestedRef.current, [source]: s.isPublishing(source) };
        setRequested({ ...requestedRef.current });
      }
    } finally {
      if (requestedRef.current[source] === nextOn) {
        pendingRef.current = { ...pendingRef.current, [source]: false };
        setPending({ ...pendingRef.current });
      }
    }
  }, []);

  const liveMicOn = tracks.some((t) => t.local && t.source === "microphone" && !t.muted);
  const liveCamOn = tracks.some((t) => t.local && t.source === "camera" && !t.muted);
  const audioBlocked = session ? !session.canPlaybackAudio() : false;
  const reconnecting = session ? session.reconnecting() !== null : false;
  const micOn = (reconnecting || pending.microphone) && requested.microphone !== undefined ? requested.microphone : liveMicOn;
  const camOn = (reconnecting || pending.camera) && requested.camera !== undefined ? requested.camera : liveCamOn;

  const live = useMemo<LiveBindings>(
    () => ({
      goLive,
      stopShare,
      bindShareEnded,
      bindConnectionLost,
      stage: session ? (muted) => <StreamerStage tracks={tracks} muted={muted} /> : undefined,
      participants: session ? session.participantCount() : undefined,
      micOn,
      cameraOn: camOn,
      toggleMicrophone: () => void toggle("microphone"),
      toggleCamera: () => void toggle("camera"),
      devicesBusy: false,
      audioBlocked,
      enableAudio: () => void session?.startAudio(),
      reconnecting,
    }),
    [
      goLive,
      stopShare,
      bindShareEnded,
      bindConnectionLost,
      session,
      tracks,
      micOn,
      camOn,
      toggle,
      audioBlocked,
      reconnecting,
    ],
  );

  return (
    <CastConsole
      trackCtx={trackCtx}
      token={streamingKey}
      resolveToken={resolveToken}
      requestPermissions={requestPermissions}
      shareScreen={shareScreen}
      endCast={endCast}
      live={live}
    />
  );
}
