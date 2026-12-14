import { useEffect, useRef, useState } from "react";
import type { ComponentProps, ReactNode } from "react";
import { useMachine } from "@xstate/react";
import { useSearchParams } from "react-router";

import { StCastStreamer as CastStreamerView } from "@dcl/one-ui";

import type { TrackContext } from "@/core/lib/telemetry/track";
import SitesLayout from "../../components/chrome/SitesLayout";
import { failureWords } from "../cast-live/answer";
import type { RoomLoss } from "../cast-live/session";
import { CastNotFoundScreen } from "../cast-not-found/CastNotFound";
import { castMachine, resolveCastSnapshot, slugToState, stateToSlug, DEFAULT_DEVICES, DEVICES_BLOCKED, type EndCastFn, type GoLiveFn, type RequestPermissionsFn, type ResolveTokenFn, type ShareScreenFn, type StopShareFn, type TrackFn } from "./machine";

/** What a real session adds to the console; the story pages leave it out. */
export type LiveBindings = {
  goLive: GoLiveFn;
  stopShare: StopShareFn;
  /** Calls `onEnded` when the browser ends the screen capture; answers the unsubscribe. */
  bindShareEnded: (onEnded: () => void) => () => void;
  /** Calls `onLost` when the room goes away while live, with why it ended; answers the unsubscribe. */
  bindConnectionLost: (onLost: (reason: RoomLoss) => void) => () => void;
  /** The room is getting its connection back: nothing published arrives meanwhile. */
  reconnecting?: boolean;
  /** The microphone or camera could not be used; `dismissDeviceError` closes the notice. */
  deviceError?: { title: string; message: string };
  dismissDeviceError?: () => void;
  /** The published media and the room's audio, shown in the live view; `muted` mutes the audio. */
  stage?: (muted: boolean) => ReactNode;
  /** The microphone and camera as published, and their toggles. */
  micOn: boolean;
  cameraOn: boolean;
  toggleMicrophone: () => void;
  toggleCamera: () => void;
  /** The browser blocked playback until a click; `enableAudio` is that click. */
  audioBlocked: boolean;
  enableAudio: () => void;
  participants?: number;
};

function endedCard(connectionLost: boolean, lossReason?: RoomLoss): { title: string; message: string; rejoin: boolean } {
  if (!connectionLost) {
    return {
      title: "Your cast has ended",
      message: "Thanks for casting. Start a new cast from the Admin Smart Item in your scene.",
      rejoin: false,
    };
  }
  if (lossReason === "removed") {
    // What the server removed has no Rejoin: the server would refuse it.
    return {
      title: "You were removed from this Cast",
      message: "The server closed your connection. To cast again, get a new stream link from the Admin Smart Item in your scene.",
      rejoin: false,
    };
  }
  if (lossReason === "ended") {
    return {
      title: "This Cast has ended",
      message: "The Cast room closed. Rejoin checks your stream link and opens its lobby.",
      rejoin: true,
    };
  }
  if (lossReason === "duplicate") {
    return {
      title: "Connected in another tab",
      message: "This Cast was opened in another tab or window. Rejoin checks your stream link and opens its lobby.",
      rejoin: true,
    };
  }
  return {
    title: "Your cast was disconnected",
    message: "The connection to the scene was lost. Rejoin checks your stream link and opens its lobby.",
    rejoin: true,
  };
}

type CastConsoleProps = {
  trackCtx: TrackContext;
  token: string;
  identity?: string;
  initialStep?: string;
  resolveToken?: ResolveTokenFn;
  requestPermissions?: RequestPermissionsFn;
  endCast?: EndCastFn;
  shareScreen?: ShareScreenFn;
  track?: TrackFn;
  live?: LiveBindings;
};

export default function CastConsole({
  trackCtx,
  token,
  identity,
  initialStep,
  resolveToken,
  requestPermissions,
  endCast,
  shareScreen,
  track,
  live,
}: CastConsoleProps) {
  const [searchParams] = useSearchParams();

  const urlStep = (searchParams.get("step")?.trim() || initialStep) ?? undefined;
  // A live session runs the whole flow once; only the story pages jump between steps.
  const stateId = live ? slugToState(undefined) : slugToState(urlStep);

  return (
    <CastConsoleInner
      key={stateId}
      stateId={stateId}
      trackCtx={trackCtx}
      token={token}
      identity={identity}
      resolveToken={resolveToken}
      requestPermissions={requestPermissions}
      endCast={endCast}
      shareScreen={shareScreen}
      track={track}
      live={live}
    />
  );
}

type InnerProps = {
  stateId: ReturnType<typeof slugToState>;
  trackCtx: TrackContext;
  token: string;
  identity?: string;
  resolveToken?: ResolveTokenFn;
  requestPermissions?: RequestPermissionsFn;
  endCast?: EndCastFn;
  shareScreen?: ShareScreenFn;
  track?: TrackFn;
  live?: LiveBindings;
};

function CastConsoleInner({
  stateId,
  trackCtx,
  token,
  identity,
  resolveToken,
  requestPermissions,
  endCast,
  shareScreen,
  track,
  live,
}: InnerProps) {
  const [, setSearchParams] = useSearchParams();
  const [name, setName] = useState(identity ?? "");

  const snapshot = useRef(
    resolveCastSnapshot({
      step: stateId,
      trackCtx,
      token,
      identity,
      resolveToken,
      requestPermissions,
      endCast,
      shareScreen,
      goLive: live?.goLive,
      stopShare: live?.stopShare,
      track,
    }),
  ).current;

  const [state, send] = useMachine(castMachine, {
    input: {
      trackCtx,
      token,
      identity,
      resolveToken,
      requestPermissions,
      endCast,
      shareScreen,
      goLive: live?.goLive,
      stopShare: live?.stopShare,
      track,
    },
    snapshot,
  });

  const bindShareEnded = live?.bindShareEnded;
  useEffect(() => bindShareEnded?.(() => send({ type: "SHARE_ENDED" })), [bindShareEnded, send]);
  const bindConnectionLost = live?.bindConnectionLost;
  // Bound only while live, the one state that acts on a lost room: binding reports a room that
  // is already gone, and an earlier state would drop that.
  const isLive = state.matches("live");
  useEffect(
    () =>
      isLive
        ? bindConnectionLost?.((reason) => send({ type: "CONNECTION_LOST", reason }))
        : undefined,
    [bindConnectionLost, send, isLive],
  );

  const value = state.matches("live") ? "live" : (state.value as string);
  const step = stateToSlug(value);

  const lastStep = useRef<string | null>(null);
  useEffect(() => {
    if (live) return;
    if (lastStep.current === step) return;
    lastStep.current = step;
    setSearchParams(
      (prev) => {
        const params = new URLSearchParams(prev);
        if (params.get("step") === step) return params;
        params.set("step", step);
        return params;
      },
      { replace: true, preventScrollReset: true },
    );
  }, [step, setSearchParams, live]);

  const placeName = state.context.info?.placeName ?? "Genesis Plaza";
  const displayName = state.context.identity || identity || "";

  // The story pages have no session: their microphone and camera switch only on screen.
  const [simMic, setSimMic] = useState(true);
  const [simCamera, setSimCamera] = useState(true);
  const [tabMuted, setTabMuted] = useState(false);

  return (
    <div className="cast-console" data-step={step}>
      {value === "tokenCheck" && (
        <StCastStreamer state="joining" streamName={placeName} toasts={[]} />
      )}

      {value === "deviceSelect" && (
        <StCastStreamer
          state="onboarding"
          streamName={placeName}
          displayName={name}
          onNameChange={setName}
          devices={state.context.devices}
          // One click runs the whole join: devices, then access, then the room.
          onJoin={() => send({ type: "SELECT_DEVICES", devices: DEFAULT_DEVICES, name, join: true })}
          toasts={[]}
        />
      )}

      {value === "permissions" && (
        <StCastStreamer
          state="joining"
          streamName={placeName}
          toasts={
            state.context.permissionsDenied
              ? [
                  {
                    id: "perm",
                    title: "Camera & microphone blocked",
                    message: DEVICES_BLOCKED,
                    action: { label: "Retry", onClick: () => send({ type: "RETRY_PERMISSIONS" }) },
                    onDismiss: () => send({ type: "BACK" }),
                  },
                ]
              : []
          }
        />
      )}

      {value === "preview" && (
        <StCastStreamer
          state="onboarding"
          streamName={placeName}
          displayName={name}
          onNameChange={setName}
          devices={state.context.devices}
          onJoin={() => send({ type: "JOIN", name })}
          toasts={
            state.context.joinWords
              ? [
                  {
                    id: "join",
                    title: state.context.rejoining
                      ? "Your cast was disconnected"
                      : "Could not join the cast",
                    message: state.context.joinWords ?? state.context.joinError,
                    action: { label: "Retry", onClick: () => send({ type: "JOIN", name }) },
                  },
                ]
              : []
          }
        />
      )}

      {value === "joining" && (
        <StCastStreamer
          state="joining"
          streamName={placeName}
          toasts={
            state.context.rejoining
              ? [
                  {
                    id: "rejoin",
                    title: "Reconnecting your cast\u{2026}",
                    message: state.context.shareDropped
                      ? "The connection to the scene was lost. Joining again with your microphone and camera as they were. Your screen share stopped: share it again once you are back."
                      : "The connection to the scene was lost. Joining again with your microphone and camera as they were.",
                    action: { label: "Leave", onClick: () => send({ type: "LEAVE" }) },
                  },
                ]
              : []
          }
        />
      )}

      {value === "live" && (
        <StCastStreamer
          state="live"
          streamName={placeName}
          displayName={displayName || "Streamer"}
          participants={live?.participants ?? 1}
          stage={live?.stage?.(tabMuted)}
          micOn={live ? live.micOn : simMic}
          cameraOn={live ? live.cameraOn : simCamera}
          onToggleMic={live ? live.toggleMicrophone : () => setSimMic((on) => !on)}
          onToggleCamera={live ? live.toggleCamera : () => setSimCamera((on) => !on)}
          sharing={state.matches({ live: "sharing" })}
          shareBusy={state.matches({ live: "publishingShare" })}
          onToggleShare={() => send({ type: "TOGGLE_SCREENSHARE" })}
          onLeaveStream={() => send({ type: "LEAVE" })}
          tabMuted={tabMuted}
          onToggleTabMute={() => setTabMuted((muted) => !muted)}
          showLive={!live?.reconnecting}
          toasts={[
            ...(live?.reconnecting
              ? [
                  {
                    id: "reconnecting",
                    title: "Reconnecting\u{2026}",
                    message: "Viewers cannot see or hear you until the connection is back.",
                  },
                ]
              : []),
            ...(live?.deviceError
              ? [
                  {
                    id: "device",
                    title: live.deviceError.title,
                    message: live.deviceError.message,
                    onDismiss: live.dismissDeviceError,
                  },
                ]
              : []),
            ...(state.context.shareDropped
              ? [
                  {
                    id: "share-dropped",
                    title: "Your screen share stopped",
                    message:
                      "The cast reconnected without your screen. Share it again so viewers can see it.",
                    action: {
                      label: "Share screen",
                      onClick: () => send({ type: "TOGGLE_SCREENSHARE" }),
                    },
                    onDismiss: () => send({ type: "DISMISS_SHARE_DROPPED" }),
                  },
                ]
              : []),
            ...(state.context.screenShareFailed
              ? [
                  {
                    id: "ss",
                    title: "Screen sharing failed",
                    message: "Your screen share stopped. Click retry to share again.",
                    action: { label: "Retry", onClick: () => send({ type: "TOGGLE_SCREENSHARE" }) },
                  },
                ]
              : []),
            ...(live?.audioBlocked && live.enableAudio
              ? [
                  {
                    id: "audio",
                    title: "Audio is paused",
                    message: "Your browser needs a click before the Cast can play sound.",
                    action: { label: "Enable audio", onClick: live.enableAudio },
                  },
                ]
              : []),
          ]}
        />
      )}

      {value === "ending" && (
        <StCastStreamer
          state="joining"
          streamName={placeName}
          toasts={[
            {
              id: "ending",
              title: "Ending your cast\u{2026}",
              message: "Closing the room and releasing your devices.",
            },
          ]}
        />
      )}

      {value === "ended" && (() => {
        const card = endedCard(state.context.connectionLost, state.context.lossReason);
        return (
          <StCastStreamer
            state="error"
            streamName={placeName}
            errorTitle={card.title}
            errorMessage={card.message}
            onRetry={card.rejoin ? () => send({ type: "RETRY" }) : undefined}
            retryLabel={card.rejoin ? "Rejoin" : undefined}
            toasts={[]}
          />
        );
      })()}

      {value === "unreachable" && (
        <StCastStreamer
          state="error"
          streamName={placeName}
          errorTitle="Could not open this stream link"
          errorMessage={failureWords(state.context.invalidReason)}
          onRetry={() => send({ type: "RETRY" })}
          retryLabel="Retry"
          toasts={[]}
        />
      )}

      {value === "invalid" && (
        <CastNotFoundScreen
          description={
            (state.context.invalidWords ?? "Invalid streaming key") +
            ". Stream links are generated on-demand by the Admin Smart Item in Decentraland scenes."
          }
        />
      )}
    </div>
  );
}

function StCastStreamer(props: ComponentProps<typeof CastStreamerView>) {
  return (
    <SitesLayout active="legal">
      <CastStreamerView {...props} />
    </SitesLayout>
  );
}
