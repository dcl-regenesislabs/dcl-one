// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

const cast = vi.hoisted(() => ({ getStreamInfo: vi.fn(), getStreamerToken: vi.fn() }));

vi.mock("@/core/lib/telemetry/track", async (original) => ({
  ...(await original<typeof import("@/core/lib/telemetry/track")>()),
  page: vi.fn(),
  track: vi.fn(),
}));
vi.mock("@/data/lib/catalyst/cast", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/cast")>()),
  ...cast,
}));
vi.mock("./session", () => ({ joinCast: vi.fn(), probeDevices: vi.fn() }));
vi.mock("./CastStage", async (original) => ({
  ...(await original<typeof import("./CastStage")>()),
  StreamerStage: () => null,
}));

import { joinCast, probeDevices, type CastSession, type Publish } from "./session";
import LiveCastStream from "./LiveCastStream";

type Source = "microphone" | "camera" | "screen_share";

/** A room stand-in: publishes what it is told to, and can be lost. */
function room(publish: Publish) {
  const listeners = new Set<() => void>();
  const on: Record<Source, boolean> = { ...publish, screen_share: false };
  const state = { closed: false, micError: null as Error | null };
  const emit = () => listeners.forEach((l) => l());
  const set = (source: Source) => async (value: boolean) => {
    if (source === "microphone" && value && state.micError) throw state.micError;
    on[source] = value;
    emit();
    return true;
  };
  const session = {
    tracks: () =>
      (["microphone", "camera"] as const)
        .filter((s) => on[s])
        .map((s) => ({ key: s, source: s, muted: false, local: true, identity: "me", track: {} })),
    participantCount: () => 1,
    subscribe: (l: () => void) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    setMicrophone: set("microphone"),
    setCamera: set("camera"),
    setScreenShare: set("screen_share"),
    isPublishing: (s: Source) => on[s],
    canPlaybackAudio: () => true,
    startAudio: async () => {},
    disconnected: () => state.closed,
    removed: () => false,
    reconnecting: () => false,
    disconnect: async () => {},
  } as unknown as CastSession;
  // As a closed room does: its publications are gone by the time anything hears of the loss.
  const lose = () => {
    state.closed = true;
    on.microphone = on.camera = on.screen_share = false;
    emit();
  };
  return { session, state, lose };
}

/** Renders the page and answers the rooms joined so far, in order. */
function setup(devices: Publish) {
  const rooms: Array<ReturnType<typeof room>> = [];
  cast.getStreamInfo.mockResolvedValue({ placeName: "Genesis Plaza", placeId: "p1", location: "0,0", isWorld: false });
  cast.getStreamerToken.mockResolvedValue({ url: "wss://lk.test", token: "jwt", roomId: "room" });
  vi.mocked(probeDevices).mockResolvedValue(devices);
  vi.mocked(joinCast).mockImplementation(async (_credentials, opts) => {
    const next = room(opts?.publish ?? { microphone: true, camera: true });
    rooms.push(next);
    return next.session;
  });
  const router = createMemoryRouter(
    [
      {
        id: "root",
        path: "/",
        loader: () => ({ sid: "s" }),
        HydrateFallback: () => null,
        children: [
          {
            path: "/cast/s/:token",
            element: <LiveCastStream trackCtx={{ sid: "s", story: "cast/stream", variant: "live" } as never} streamingKey="key" />,
          },
        ],
      },
    ],
    { initialEntries: ["/cast/s/key"] },
  );
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return rooms;
}

async function goLive() {
  fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
  await screen.findByRole("button", { name: "Leave stream" });
}

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

describe("the Cast speaker page after a lost room", () => {
  it("joins again with the microphone and camera as they were, not as first granted", async () => {
    const rooms = setup({ microphone: true, camera: true });
    await goLive();
    fireEvent.click(screen.getByRole("button", { name: "Turn camera off" }));
    await screen.findByRole("button", { name: "Turn camera on" });

    act(() => rooms[0]!.lose());
    await waitFor(() => expect(joinCast).toHaveBeenCalledTimes(2));
    expect(vi.mocked(joinCast).mock.calls[1]![1]?.publish).toEqual({ microphone: true, camera: false });
    await screen.findByRole("button", { name: "Leave stream" });
    expect(screen.queryByText("Viewers cannot see or hear you")).toBeNull();
    expect(screen.queryByText("Your screen share stopped")).toBeNull();
  });

  it("tells a streamer who was only sharing their screen that nothing is on and the share stopped", async () => {
    // A desktop browser: with a screen to share, the page goes live without either device.
    vi.stubGlobal("navigator", { ...navigator, mediaDevices: { getDisplayMedia: () => {} } });
    const rooms = setup({ microphone: false, camera: false });
    await goLive();
    expect(await screen.findByText("Camera & microphone blocked")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Share screen" }));
    await screen.findByRole("button", { name: "Stop sharing" });
    // The share answers the notice about having neither device.
    await waitFor(() => expect(screen.queryByText("Camera & microphone blocked")).toBeNull());

    act(() => rooms[0]!.lose());
    await waitFor(() => expect(joinCast).toHaveBeenCalledTimes(2));
    expect(await screen.findByText("Viewers cannot see or hear you")).toBeTruthy();
    expect(screen.getByText("Your screen share stopped")).toBeTruthy();
  });

  it("tells a streamer with a camera that the rejoin came back without their screen share", async () => {
    const rooms = setup({ microphone: true, camera: true });
    await goLive();
    fireEvent.click(screen.getByRole("button", { name: "Share screen" }));
    await screen.findByRole("button", { name: "Stop sharing" });

    act(() => rooms[0]!.lose());
    await waitFor(() => expect(joinCast).toHaveBeenCalledTimes(2));
    expect(vi.mocked(joinCast).mock.calls[1]![1]?.publish).toEqual({ microphone: true, camera: true });
    await screen.findByRole("button", { name: "Leave stream" });
    expect(screen.getByText("Your screen share stopped")).toBeTruthy();
    // The console's own control, and the notice's way back to sharing.
    expect(screen.getAllByRole("button", { name: "Share screen" })).toHaveLength(2);
  });

  it("does not try again a rejoin the server refused, and shows its reason", async () => {
    const rooms = setup({ microphone: true, camera: true });
    await goLive();
    cast.getStreamerToken.mockRejectedValue(Object.assign(new Error("Invalid streaming key"), { status: 404 }));
    act(() => rooms[0]!.lose());
    expect(await screen.findByText("Your cast was disconnected")).toBeTruthy();
    expect(screen.getByText("Invalid streaming key")).toBeTruthy();
    expect(cast.getStreamerToken).toHaveBeenCalledTimes(2);
    expect(joinCast).toHaveBeenCalledTimes(1);
  });

  it("rejoins a room that was already lost when the page went live", async () => {
    const rooms = setup({ microphone: true, camera: true });
    vi.mocked(joinCast).mockImplementationOnce(async (_credentials, opts) => {
      const next = room(opts!.publish!);
      rooms.push(next);
      // Lost with no event once the page renders it, which is before anything listens for it.
      const tracks = next.session.tracks;
      next.session.tracks = () => {
        next.state.closed = true;
        return tracks();
      };
      return next.session;
    });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await waitFor(() => expect(joinCast).toHaveBeenCalledTimes(2));
    await screen.findByRole("button", { name: "Leave stream" });
  });
});

describe("the Cast speaker page's device notices", () => {
  it("names a refused microphone, keeps that notice when the camera is toggled, and clears it once the microphone works", async () => {
    const rooms = setup({ microphone: false, camera: true });
    await goLive();
    const refused = new Error("denied");
    refused.name = "NotAllowedError";
    rooms[0]!.state.micError = refused;
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    expect(await screen.findByText("Microphone unavailable")).toBeTruthy();
    expect(screen.getByText(/blocking the microphone/)).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Turn camera off" }));
    await screen.findByRole("button", { name: "Turn camera on" });
    expect(screen.getByText("Microphone unavailable")).toBeTruthy();

    rooms[0]!.state.micError = null;
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    await waitFor(() => expect(screen.queryByText("Microphone unavailable")).toBeNull());
  });
});
