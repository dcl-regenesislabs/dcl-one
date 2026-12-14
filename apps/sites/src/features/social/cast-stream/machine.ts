import { delay, makeStepSlugs } from "@/core/lib/stories/index";
import { toErrorMessage } from "@/core/lib/errors";
import { CatalystError } from "@/data/lib/catalyst/client";
import { and, assign, fromPromise, setup } from "xstate";

import { track as defaultTrack, type TrackContext, type TrackFn } from "@/core/lib/telemetry/track";

import { JOIN_TIMEOUT_MS, NO_ANSWER, TOKEN_TIMEOUT_MS, failureWords } from "../cast-live/answer";
import type { RoomLoss } from "../cast-live/session";

export type { TrackFn };

type StreamInfo = {
  placeName: string;
  placeId: string;
  location: string;
  isWorld: boolean;
};

type StreamerCredentials = {
  url: string;
  token: string;
  roomId: string;
  identity?: string;
};

type DeviceSelection = {
  mic: string;
  speaker: string;
  camera: string;
};

/** The stream link checked; credentials come with it only where the token is minted up front. */
export type TokenResult = { info: StreamInfo; credentials?: StreamerCredentials };

export type ResolveTokenFn = (args: {
  token: string;
  identity: string;
  signal?: AbortSignal;
}) => Promise<TokenResult>;

export type RequestPermissionsFn = (args: {
  devices: DeviceSelection;
  signal?: AbortSignal;
}) => Promise<{ granted: boolean }>;

export type EndCastFn = (args: { signal?: AbortSignal }) => Promise<void>;

/** Joins the room as the streamer (token, connect, publish) and answers the credentials used. */
export type GoLiveFn = (args: {
  token: string;
  identity: string;
  devices: DeviceSelection;
  signal?: AbortSignal;
}) => Promise<StreamerCredentials>;

export type StopShareFn = () => void;

export type ShareScreenFn = (args: {
  signal?: AbortSignal;
}) => Promise<{ published: boolean }>;

type CastInput = {
  trackCtx: TrackContext;
  token: string;
  identity?: string;
  resolveToken?: ResolveTokenFn;
  requestPermissions?: RequestPermissionsFn;
  endCast?: EndCastFn;
  shareScreen?: ShareScreenFn;
  goLive?: GoLiveFn;
  stopShare?: StopShareFn;
  track?: TrackFn;
};

type CastContext = {
  trackCtx: TrackContext;
  token: string;
  identity: string;
  resolveToken: ResolveTokenFn;
  requestPermissions: RequestPermissionsFn;
  endCast: EndCastFn;
  shareScreen: ShareScreenFn;
  goLive: GoLiveFn;
  stopShare: StopShareFn;
  track: TrackFn;
  info?: StreamInfo;
  credentials?: StreamerCredentials;
  devices: DeviceSelection;
  permissionsDenied: boolean;
  /** The devices were chosen with the page's one join action: go live once access is granted. */
  joinOnGrant: boolean;
  screenSharing: boolean;
  screenShareFailed: boolean;
  /** Why the join failed, as the error says it: for telemetry and the console. */
  joinError?: string;
  /** What the page says of that join: the server's own words for its refusal, what to do about
   * the devices, or plain words. */
  joinWords?: string;
  /** The room went away while live (closed, removed, duplicate, or reconnection gave up). */
  connectionLost: boolean;
  /** Why the room went away when `connectionLost` is true. */
  lossReason?: RoomLoss;
  /** Joining again by itself after a lost room, until the cast is live again. */
  rejoining: boolean;
  /** A rejoin dropped the screen share: the browser needs a click to share again. */
  shareDropped: boolean;
  /** Automatic rejoins since the cast was last live for `STABLE_LIVE_MS`. */
  rejoins: number;
  /** Why the link check failed, as the error says it: for telemetry and the console. */
  invalidReason?: string;
  /** The server's own words for a key it refused; none for a check that failed another way. */
  invalidWords?: string;
};

type CastEvent =
  /** `join`: the page's one join action chose the devices; join as soon as access is granted. */
  | { type: "SELECT_DEVICES"; devices: DeviceSelection; name?: string; join?: boolean }
  | { type: "GRANT" }
  | { type: "RETRY_PERMISSIONS" }
  | { type: "JOIN"; name?: string }
  | { type: "BACK" }
  | { type: "TOGGLE_SCREENSHARE" }
  | { type: "SHARE_ENDED" }
  | { type: "DISMISS_SHARE_DROPPED" }
  /** `reason`: why the room went away; defaults to `"network"`. */
  | { type: "CONNECTION_LOST"; reason?: RoomLoss }
  | { type: "LEAVE" }
  | { type: "RETRY" };

export const CAST_EVENTS = {
  tokenChecked: "cast_token_checked",
  tokenValid: "cast_token_valid",
  invalidToken: "cast_invalid_token",
  tokenUnreachable: "cast_token_unreachable",
  devicesSelected: "cast_devices_selected",
  permissionsGranted: "cast_permissions_granted",
  permissionsDenied: "cast_permissions_denied",
  previewReady: "cast_preview_ready",
  joinRequested: "cast_join_requested",
  joinFailed: "cast_join_failed",
  connectionLost: "cast_connection_lost",
  wentLive: "cast_went_live",
  screenshareStarted: "cast_screenshare_started",
  screenshareFailed: "cast_screenshare_failed",
  ending: "cast_ending",
  ended: "cast_ended",
} as const;

export { JOIN_TIMEOUT_MS, NO_ANSWER, TOKEN_TIMEOUT_MS };

export const STATE_TO_SLUG = {
  tokenCheck: "token-check",
  deviceSelect: "device-select",
  permissions: "permissions",
  preview: "preview",
  joining: "joining",
  live: "live",
  ending: "ending",
  ended: "ended",
  invalid: "invalid",
  unreachable: "unreachable",
} as const;

type CastStateId = keyof typeof STATE_TO_SLUG;
type CastStepSlug = (typeof STATE_TO_SLUG)[CastStateId];

export const FIRST_STEP_SLUG: CastStepSlug = STATE_TO_SLUG.tokenCheck;

const stepSlugs = makeStepSlugs(STATE_TO_SLUG, "tokenCheck");

export const SLUG_TO_STATE: Record<CastStepSlug, CastStateId> = stepSlugs.slugToState;

export const stateToSlug: (value: string) => CastStepSlug = stepSlugs.toSlug;

export const slugToState: (slug: string | null | undefined) => CastStateId = stepSlugs.toState;

/** Lost rooms the page joins again by itself before it stops and offers the reload. */
export const MAX_AUTO_REJOINS = 3;
/** How long a cast is live before earlier automatic rejoins stop counting. */
const STABLE_LIVE_MS = 60_000;

export const DEFAULT_DEVICES: DeviceSelection = {
  mic: "Default - Microphone",
  speaker: "Default - Speakers",
  camera: "Default - Camera",
};

const SIM_STREAM_INFO: StreamInfo = {
  placeName: "Genesis Plaza",
  placeId: "0f5eddf5-d79f-4129-9456-28f0f9cb47f3",
  location: "0,0",
  isWorld: false,
};

export const simulateResolveToken: ResolveTokenFn = async ({
  token,
  identity,
  signal,
}) => {
  await delay(350, signal);
  const t = token.trim();
  // As the server refuses a key: in its own words, which the page shows.
  if (!t) throw new CatalystError("Invalid streaming key", "", 400, true);
  if (t.toLowerCase() === "expired") throw new CatalystError("Streaming token has expired", "", 401, true);
  return {
    info: SIM_STREAM_INFO,
    credentials: {
      url: "wss://livekit.decentraland.org",
      token: `SIMULATED.${btoaSafe(`${identity || "Speaker"}:${SIM_STREAM_INFO.location}`)}.stub-livekit-jwt`,
      roomId: `scene-${SIM_STREAM_INFO.location}-${slugifyRoom(SIM_STREAM_INFO.placeName)}`,
      identity: identity || "Speaker",
    },
  };
};

export const simulateGrant: RequestPermissionsFn = async ({ signal }) => {
  await delay(250, signal);
  return { granted: true };
};

const simulateEndCast: EndCastFn = async ({ signal }) => {
  await delay(300, signal);
};

export const simulateShareScreen: ShareScreenFn = async ({ signal }) => {
  await delay(200, signal);
  return { published: true };
};

const simulateGoLive: GoLiveFn = async ({ identity, signal }) => {
  await delay(300, signal);
  return {
    url: "wss://livekit.decentraland.org",
    token: `SIMULATED.${btoaSafe(`${identity || "Speaker"}:${SIM_STREAM_INFO.location}`)}.stub-livekit-jwt`,
    roomId: `scene-${SIM_STREAM_INFO.location}-${slugifyRoom(SIM_STREAM_INFO.placeName)}`,
    identity: identity || "Speaker",
  };
};

const noStopShare: StopShareFn = () => {};

function btoaSafe(s: string): string {
  try {
    if (typeof btoa === "function") {
      const bytes = new TextEncoder().encode(s);
      let binary = "";
      for (const byte of bytes) binary += String.fromCharCode(byte);
      return btoa(binary);
    }
  } catch {
  }
  return s;
}

function slugifyRoom(name: string): string {
  return name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}

function isStub(context: CastContext): boolean {
  return context.goLive === simulateGoLive;
}

/** An invocation whose actor was stopped (a React StrictMode remount, leaving the page) never
 * settles: its abort must not reach the restarted machine as a failure. */
function unlessAborted<T>(signal: AbortSignal, run: () => Promise<T>): Promise<T> {
  return run().catch((err: unknown) => {
    if (signal.aborted) return new Promise<T>(() => {});
    throw err;
  });
}

/** The server's own words for a refusal (a 4xx with a message): they are for the person. None
 * for any other error, whose text is not. */
function refusalWords(e: unknown): string | undefined {
  if (e instanceof CatalystError) {
    return e.serverMessage && e.status >= 400 && e.status < 500 ? e.message : undefined;
  }
  if (e instanceof Error && e.message) {
    const status = (e as { status?: unknown }).status;
    if (typeof status === "number" && status >= 400 && status < 500) return e.message;
  }
  return undefined;
}

/** What the page says when the browser gives no camera and no microphone: the person or the
 * browser refused them, or there is none to open. Another try alone changes nothing. */
export const DEVICES_BLOCKED = "Allow access to your camera and microphone, then retry to continue.";
export const DEVICES_MISSING =
  "No camera or microphone was found, or another app uses it. Connect one or close that app, then retry.";

/** The words for a join that failed at the devices, from the browser's error: refused
 * (`NotAllowedError`, `SecurityError`, a permission message), or none to open (`NotFoundError`,
 * `NotReadableError`: in use). None for any other error. */
function deviceWords(e: unknown): string | undefined {
  if (e instanceof CatalystError) return undefined;
  const { name, message } = (e ?? {}) as { name?: unknown; message?: unknown };
  if (name === "NotAllowedError" || name === "SecurityError") return DEVICES_BLOCKED;
  if (name === "NotFoundError" || name === "NotReadableError") return DEVICES_MISSING;
  return typeof message === "string" && /permission/i.test(message) ? DEVICES_BLOCKED : undefined;
}

export const castMachine = setup({
  types: {
    context: {} as CastContext,
    events: {} as CastEvent,
    input: {} as CastInput,
  },
  actors: {
    resolveToken: fromPromise<
      TokenResult,
      { token: string; identity: string; resolveToken: ResolveTokenFn }
    >(({ input, signal }) =>
      unlessAborted(signal, () =>
        input.resolveToken({ token: input.token, identity: input.identity, signal }),
      ),
    ),
    requestPermissions: fromPromise<
      { granted: boolean },
      { devices: DeviceSelection; requestPermissions: RequestPermissionsFn }
    >(({ input, signal }) =>
      unlessAborted(signal, () => input.requestPermissions({ devices: input.devices, signal })),
    ),
    endCast: fromPromise<void, { endCast: EndCastFn }>(({ input, signal }) =>
      unlessAborted(signal, () => input.endCast({ signal })),
    ),
    shareScreen: fromPromise<{ published: boolean }, { shareScreen: ShareScreenFn }>(
      ({ input, signal }) => unlessAborted(signal, () => input.shareScreen({ signal })),
    ),
    goLive: fromPromise<
      StreamerCredentials,
      { token: string; identity: string; devices: DeviceSelection; goLive: GoLiveFn }
    >(({ input, signal }) =>
      unlessAborted(signal, () =>
        input.goLive({
          token: input.token,
          identity: input.identity,
          devices: input.devices,
          signal,
        }),
      ),
    ),
  },
  actions: {
    trackTokenChecked: ({ context }) =>
      context.track(CAST_EVENTS.tokenChecked, {}, context.trackCtx),
    setTokenResult: assign({
      info: ({ event }) =>
        "output" in event ? (event.output as TokenResult).info : undefined,
      credentials: ({ event }) =>
        "output" in event ? (event.output as TokenResult).credentials : undefined,
    }),
    trackTokenValid: ({ context }) =>
      context.track(
        CAST_EVENTS.tokenValid,
        { place_name: context.info?.placeName, is_world: context.info?.isWorld },
        context.trackCtx,
      ),
    setInvalidReason: assign({
      invalidReason: ({ event }) => {
        if ("error" in event) {
          const e = (event as { error: unknown }).error;
          return toErrorMessage(e, "Invalid streaming key");
        }
        return "Invalid streaming key";
      },
      invalidWords: ({ event }) => refusalWords((event as { error?: unknown }).error),
    }),
    logInvalidReason: ({ context }) => console.warn("Cast link check failed:", context.invalidReason),
    trackInvalidToken: ({ context }) =>
      context.track(
        CAST_EVENTS.invalidToken,
        { reason: context.invalidReason ?? "Invalid streaming key" },
        context.trackCtx,
      ),
    trackTokenUnreachable: ({ context }) =>
      context.track(
        CAST_EVENTS.tokenUnreachable,
        { reason: context.invalidReason ?? NO_ANSWER },
        context.trackCtx,
      ),
    setDevices: assign({
      devices: ({ context, event }) =>
        event.type === "SELECT_DEVICES" ? event.devices : context.devices,
      identity: ({ context, event }) =>
        event.type === "SELECT_DEVICES" && event.name?.trim()
          ? event.name.trim()
          : context.identity,
      joinOnGrant: ({ event }) => event.type === "SELECT_DEVICES" && event.join === true,
    }),
    setJoinName: assign({
      identity: ({ context, event }) =>
        event.type === "JOIN" && event.name?.trim() ? event.name.trim() : context.identity,
    }),
    trackDevicesSelected: ({ context }) =>
      context.track(
        CAST_EVENTS.devicesSelected,
        {
          mic: context.devices.mic,
          speaker: context.devices.speaker,
          camera: context.devices.camera,
        },
        context.trackCtx,
      ),
    clearDenied: assign({ permissionsDenied: false }),
    setDenied: assign({ permissionsDenied: true }),
    trackPermissionsGranted: ({ context }) =>
      context.track(CAST_EVENTS.permissionsGranted, {}, context.trackCtx),
    trackPermissionsDenied: ({ context }) =>
      context.track(CAST_EVENTS.permissionsDenied, {}, context.trackCtx),
    trackPreviewReady: ({ context }) =>
      context.track(CAST_EVENTS.previewReady, {}, context.trackCtx),
    trackJoinRequested: ({ context }) =>
      context.track(CAST_EVENTS.joinRequested, {}, context.trackCtx),
    setLiveCredentials: assign({
      credentials: ({ context, event }) =>
        "output" in event ? (event.output as StreamerCredentials) : context.credentials,
      joinError: undefined,
      joinWords: undefined,
    }),
    setJoinError: assign(({ event }) => {
      const e = "error" in event ? (event as { error: unknown }).error : null;
      const joinError = toErrorMessage(e, "Could not join the cast");
      return { joinError, joinWords: refusalWords(e) ?? deviceWords(e) ?? failureWords(joinError) };
    }),
    logJoinError: ({ context }) => console.warn("Cast join failed:", context.joinError),
    trackJoinFailed: ({ context }) =>
      context.track(CAST_EVENTS.joinFailed, { reason: context.joinError }, context.trackCtx),
    stopShare: ({ context }) => context.stopShare(),
    clearJoinError: assign({ joinError: undefined, joinWords: undefined }),
    clearRejoining: assign({ rejoining: false }),
    clearRejoins: assign({ rejoins: 0 }),
    setRejoining: assign({
      rejoining: true,
      rejoins: ({ context }) => context.rejoins + 1,
      shareDropped: ({ context }) => context.shareDropped || context.screenSharing,
      screenSharing: false,
      screenShareFailed: false,
    }),
    setConnectionLost: assign({
      connectionLost: true,
      screenSharing: false,
      rejoining: false,
      lossReason: ({ event }) => (event.type === "CONNECTION_LOST" ? (event.reason ?? "network") : "network"),
    }),
    trackConnectionLost: ({ context }) =>
      context.track(
        CAST_EVENTS.connectionLost,
        { room_id: context.credentials?.roomId },
        context.trackCtx,
      ),
    trackWentLive: ({ context }) =>
      context.track(
        CAST_EVENTS.wentLive,
        // `rejoin`: the same cast live again after a lost room, not another go-live.
        { room_id: context.credentials?.roomId, stub: isStub(context), rejoin: context.rejoining },
        context.trackCtx,
      ),
    clearShareDropped: assign({ shareDropped: false }),
    setSharing: assign({ screenSharing: true, screenShareFailed: false, shareDropped: false }),
    clearSharing: assign({ screenSharing: false }),
    setShareFailed: assign({ screenSharing: false, screenShareFailed: true }),
    trackScreenshareStarted: ({ context }) =>
      context.track(
        CAST_EVENTS.screenshareStarted,
        { room_id: context.credentials?.roomId, stub: isStub(context) },
        context.trackCtx,
      ),
    trackScreenshareFailed: ({ context }) =>
      context.track(
        CAST_EVENTS.screenshareFailed,
        { room_id: context.credentials?.roomId, stub: isStub(context) },
        context.trackCtx,
      ),
    trackEnding: ({ context }) =>
      context.track(CAST_EVENTS.ending, {}, context.trackCtx),
    trackEnded: ({ context }) =>
      context.track(CAST_EVENTS.ended, { stub: isStub(context) }, context.trackCtx),
  },
  delays: { tokenTimeout: TOKEN_TIMEOUT_MS, joinTimeout: JOIN_TIMEOUT_MS },
  guards: {
    // The request failed (network, 5xx): the server did not refuse the key.
    unanswered: ({ event }) => {
      const e = (event as { error?: unknown }).error;
      return e instanceof CatalystError && (e.status === 0 || e.status >= 500);
    },
    granted: ({ event }) =>
      "output" in event && (event.output as { granted: boolean }).granted === true,
    joinOnGrant: ({ context }) => context.joinOnGrant,
    canRejoin: ({ context, event }) =>
      event.type === "CONNECTION_LOST" &&
      (event.reason ?? "network") === "network" &&
      context.rejoins < MAX_AUTO_REJOINS,
    published: ({ event }) =>
      "output" in event && (event.output as { published: boolean }).published === true,
  },
}).createMachine({
  id: "castConsole",
  context: ({ input }) => ({
    trackCtx: input.trackCtx,
    token: input.token,
    identity: input.identity ?? "",
    resolveToken: input.resolveToken ?? simulateResolveToken,
    requestPermissions: input.requestPermissions ?? simulateGrant,
    endCast: input.endCast ?? simulateEndCast,
    shareScreen: input.shareScreen ?? simulateShareScreen,
    goLive: input.goLive ?? simulateGoLive,
    stopShare: input.stopShare ?? noStopShare,
    track: input.track ?? defaultTrack,
    devices: DEFAULT_DEVICES,
    permissionsDenied: false,
    joinOnGrant: false,
    screenSharing: false,
    screenShareFailed: false,
    connectionLost: false,
    rejoining: false,
    shareDropped: false,
    rejoins: 0,
  }),
  initial: "tokenCheck",
  states: {
    tokenCheck: {
      entry: "trackTokenChecked",
      invoke: {
        id: "resolveToken",
        src: "resolveToken",
        input: ({ context }) => ({
          token: context.token,
          identity: context.identity,
          resolveToken: context.resolveToken,
        }),
        onDone: {
          target: "deviceSelect",
          actions: ["setTokenResult", "trackTokenValid"],
        },
        onError: [
          {
            guard: "unanswered",
            target: "unreachable",
            actions: ["setInvalidReason", "logInvalidReason", "trackTokenUnreachable"],
          },
          { target: "invalid", actions: ["setInvalidReason", "logInvalidReason", "trackInvalidToken"] },
        ],
      },
      after: {
        tokenTimeout: {
          target: "unreachable",
          actions: [
            assign({ invalidReason: NO_ANSWER, invalidWords: undefined }),
            "logInvalidReason",
            "trackTokenUnreachable",
          ],
        },
      },
    },

    deviceSelect: {
      entry: ["clearJoinError", "clearRejoining"],
      on: {
        SELECT_DEVICES: {
          target: "permissions",
          actions: ["setDevices", "trackDevicesSelected"],
        },
      },
    },

    permissions: {
      entry: "clearDenied",
      invoke: {
        id: "requestPermissions",
        src: "requestPermissions",
        input: ({ context }) => ({
          devices: context.devices,
          requestPermissions: context.requestPermissions,
        }),
        onDone: [
          {
            guard: and(["granted", "joinOnGrant"]),
            target: "joining",
            actions: ["trackPermissionsGranted", "clearJoinError", "trackJoinRequested"],
          },
          {
            guard: "granted",
            target: "preview",
            actions: "trackPermissionsGranted",
          },
          {
            actions: ["setDenied", "trackPermissionsDenied"],
          },
        ],
        onError: {
          actions: ["setDenied", "trackPermissionsDenied"],
        },
      },
      on: {
        RETRY_PERMISSIONS: { target: "permissions", reenter: true },
        BACK: { target: "deviceSelect" },
      },
    },

    preview: {
      entry: "trackPreviewReady",
      on: {
        JOIN: {
          target: "joining",
          actions: ["setJoinName", "clearJoinError", "trackJoinRequested"],
        },
        BACK: { target: "deviceSelect" },
      },
    },

    joining: {
      on: {
        // A rejoin can take a while: the streamer may end the cast instead of waiting.
        LEAVE: { target: "ending", actions: "trackEnding" },
      },
      invoke: {
        id: "goLive",
        src: "goLive",
        input: ({ context }) => ({
          token: context.token,
          identity: context.identity,
          devices: context.devices,
          goLive: context.goLive,
        }),
        onDone: { target: "live", actions: "setLiveCredentials" },
        onError: { target: "preview", actions: ["setJoinError", "logJoinError", "trackJoinFailed"] },
      },
      after: {
        joinTimeout: {
          target: "preview",
          actions: [assign({ joinError: NO_ANSWER, joinWords: NO_ANSWER }), "logJoinError", "trackJoinFailed"],
        },
      },
    },

    live: {
      // `rejoining` lasts until here so the event can tell a rejoin from a go-live.
      entry: ["trackWentLive", "clearRejoining"],
      initial: "idle",
      on: {
        LEAVE: { target: "ending", actions: "trackEnding" },
        CONNECTION_LOST: [
          // A lost room is joined again as it was; a failed join lands on preview with its reason.
          {
            guard: "canRejoin",
            target: "joining",
            actions: ["trackConnectionLost", "setRejoining"],
          },
          { target: "ended", actions: ["setConnectionLost", "trackConnectionLost"] },
        ],
      },
      after: {
        [STABLE_LIVE_MS]: { actions: "clearRejoins" },
      },
      states: {
        idle: {
          on: {
            TOGGLE_SCREENSHARE: { target: "publishingShare", actions: "clearShareDropped" },
            DISMISS_SHARE_DROPPED: { actions: "clearShareDropped" },
          },
        },
        publishingShare: {
          invoke: {
            id: "shareScreen",
            src: "shareScreen",
            input: ({ context }) => ({ shareScreen: context.shareScreen }),
            onDone: [
              {
                guard: "published",
                target: "sharing",
                actions: ["setSharing", "trackScreenshareStarted"],
              },
              {
                target: "idle",
                actions: ["setShareFailed", "trackScreenshareFailed"],
              },
            ],
            onError: {
              target: "idle",
              actions: ["setShareFailed", "trackScreenshareFailed"],
            },
          },
        },
        sharing: {
          on: {
            TOGGLE_SCREENSHARE: { target: "idle", actions: ["stopShare", "clearSharing"] },
            // The browser's own "Stop sharing" ended the capture.
            SHARE_ENDED: { target: "idle", actions: "clearSharing" },
          },
        },
      },
    },

    ending: {
      invoke: {
        id: "endCast",
        src: "endCast",
        input: ({ context }) => ({ endCast: context.endCast }),
        onDone: { target: "ended" },
        onError: { target: "ended" },
      },
    },

    ended: {
      entry: "trackEnded",
      // Rejoin: the same link, checked again, then its lobby.
      on: {
        RETRY: {
          target: "tokenCheck",
          actions: assign({
            connectionLost: false,
            lossReason: undefined,
            rejoining: false,
            shareDropped: false,
            rejoins: 0,
            screenSharing: false,
            screenShareFailed: false,
          }),
        },
      },
    },

    invalid: {
      on: {
        RETRY: { target: "tokenCheck" },
      },
    },

    // The link check failed or got no answer: nothing says the key is bad.
    unreachable: { on: { RETRY: { target: "tokenCheck" } } },
  },
});

export function resolveCastSnapshot(args: {
  step: CastStateId;
  trackCtx: TrackContext;
  token: string;
  identity?: string;
  resolveToken?: ResolveTokenFn;
  requestPermissions?: RequestPermissionsFn;
  endCast?: EndCastFn;
  shareScreen?: ShareScreenFn;
  goLive?: GoLiveFn;
  stopShare?: StopShareFn;
  track?: TrackFn;
}) {
  const {
    step,
    trackCtx,
    token,
    identity,
    resolveToken,
    requestPermissions,
    endCast,
    shareScreen,
    goLive,
    stopShare,
    track,
  } = args;
  // A step that runs a request starts from the beginning of the real flow.
  if (step === "tokenCheck" || step === "joining") return undefined;

  const context: CastContext = {
    trackCtx,
    token,
    identity: identity ?? "",
    resolveToken: resolveToken ?? simulateResolveToken,
    requestPermissions: requestPermissions ?? simulateGrant,
    endCast: endCast ?? simulateEndCast,
    shareScreen: shareScreen ?? simulateShareScreen,
    goLive: goLive ?? simulateGoLive,
    stopShare: stopShare ?? noStopShare,
    track: track ?? defaultTrack,
    devices: DEFAULT_DEVICES,
    permissionsDenied: false,
    joinOnGrant: false,
    screenSharing: false,
    screenShareFailed: false,
    connectionLost: false,
    rejoining: false,
    shareDropped: false,
    rejoins: 0,
    info: SIM_STREAM_INFO,
    credentials: {
      url: "wss://livekit.decentraland.org",
      token: "SIMULATED.preview.stub-livekit-jwt",
      roomId: `scene-${SIM_STREAM_INFO.location}-${slugifyRoom(SIM_STREAM_INFO.placeName)}`,
      identity: identity || "Speaker",
    },
    invalidReason: step === "invalid" ? "Invalid streaming key" : undefined,
  };
  const value = step === "live" ? { live: "idle" } : step;
  return castMachine.resolveState({ value, context });
}
