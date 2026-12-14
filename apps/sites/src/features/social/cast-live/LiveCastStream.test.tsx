// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

const room = vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
  return {
    lost: false,
    lossReason: "network" as "network" | "removed" | "ended" | "duplicate",
    reconnecting: null as string | null,
    publishing: { microphone: false, camera: false, screen_share: false },
    setMicrophone: vi.fn<(_: boolean) => Promise<void>>(),
    setCamera: vi.fn<(_: boolean) => Promise<void>>(),
    setScreenShare: vi.fn<(_: boolean) => Promise<boolean>>().mockResolvedValue(true),
    listeners: new Set<() => void>(),
  };
});
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
vi.mock("../../components/chrome/SitesLayout", () => ({ default: ({ children }: { children: import("react").ReactNode }) => <>{children}</> }));
vi.mock("@/data/lib/catalyst/cast", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/cast")>()),
  getStreamInfo: async () => ({ placeName: "Test Plaza", placeId: "p1", location: "1,2", isWorld: false }),
  getStreamerToken: async () => ({ url: "wss://livekit.test", token: "jwt", roomId: "room-1", identity: "Ada" }),
}));
vi.mock("./session", async (original) => ({
  ...(await original<typeof import("./session")>()),
  probeDevices: async () => ({ microphone: true, camera: true }),
  joinCast: async () => ({
    tracks: () => [],
    participantCount: () => 1,
    reconnecting: () => room.reconnecting,
    isPublishing: (src: "microphone" | "camera" | "screen_share") => room.publishing[src],
    setMicrophone: (on: boolean) => room.setMicrophone(on),
    setCamera: (on: boolean) => room.setCamera(on),
    setScreenShare: (on: boolean) => room.setScreenShare(on),
    canPlaybackAudio: () => true,
    disconnected: () => room.lost,
    lossReason: () => room.lossReason,
    subscribe: (l: () => void) => (room.listeners.add(l), () => room.listeners.delete(l)),
    disconnect: async () => {},
  }),
}));

import LiveCastStream from "./LiveCastStream";
import { MAX_AUTO_REJOINS } from "../cast-stream/machine";

/** The streamer page after a click on JOIN NOW, live in its room. */
async function live() {
  const Page = () => <LiveCastStream trackCtx={{ sid: "sid", story: "cast/stream", variant: "live" }} streamingKey="stream-key" />;
  render(<RouterProvider router={createMemoryRouter([{ path: "/", Component: Page }])} />);
  fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
  await screen.findByRole("button", { name: "Leave stream" });
}

/** The room goes away. */
function end(lossReason: "network" | "removed" | "ended" | "duplicate") {
  Object.assign(room, { lost: true, lossReason });
  act(() => room.listeners.forEach((l) => l()));
}

afterEach(() => {
  cleanup();
  Object.assign(room, {
    lost: false,
    lossReason: "network",
    reconnecting: null,
    publishing: { microphone: false, camera: false, screen_share: false },
  });
  room.setMicrophone.mockReset();
  room.setCamera.mockReset();
  room.setScreenShare.mockReset().mockResolvedValue(true);
  room.listeners.clear();
});

describe("the Cast streamer page", () => {
  it.each([
    { reason: "removed", title: "You were removed from this Cast", rejoin: false },
    { reason: "ended", title: "This Cast has ended", rejoin: true },
    { reason: "duplicate", title: "Connected in another tab", rejoin: true },
    { reason: "network", title: "Your cast was disconnected", rejoin: true },
  ] as const)("shows \"$title\" on $reason with rejoin=$rejoin", async ({ reason, title, rejoin }) => {
    await live();
    if (reason === "network") {
      for (let i = 0; i < MAX_AUTO_REJOINS; i++) {
        end("network");
        room.lost = false;
        await screen.findByRole("button", { name: "Leave stream" });
      }
    }
    end(reason);
    expect(screen.getByRole("alertdialog", { name: title })).toBeTruthy();
    expect(screen.queryAllByRole("button", { name: "Rejoin" })).toHaveLength(rejoin ? 1 : 0);
  });

  it("ends a room that was gone before the page listened to it", async () => {
    room.lost = true;
    room.lossReason = "ended";
    const Page = () => <LiveCastStream trackCtx={{ sid: "sid", story: "cast/stream", variant: "live" }} streamingKey="stream-key" />;
    render(<RouterProvider router={createMemoryRouter([{ path: "/", Component: Page }])} />);
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    expect(await screen.findByText("Could not join the cast")).toBeTruthy();
  });

  it("cancels a pending microphone enable while connected and keeps Stop sharing across reconnect republish", async () => {
    room.setMicrophone.mockImplementation(() => new Promise<void>(() => {}));
    await live();
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    expect(room.setMicrophone).toHaveBeenLastCalledWith(true);
    // While the enable is still pending, the button flips to Mute microphone and a second click cancels it.
    fireEvent.click(screen.getByRole("button", { name: "Mute microphone" }));
    expect(room.setMicrophone).toHaveBeenLastCalledWith(false);

    // Start sharing screen, then simulate LiveKit full-reconnect unpublish + republish.
    room.publishing.screen_share = true;
    fireEvent.click(screen.getByRole("button", { name: "Share screen" }));
    await screen.findByRole("button", { name: "Stop sharing" });

    room.reconnecting = "all";
    room.publishing.screen_share = false;
    act(() => room.listeners.forEach((l) => l()));
    room.publishing.screen_share = true;
    room.reconnecting = null;
    act(() => room.listeners.forEach((l) => l()));
    expect(screen.getByRole("button", { name: "Stop sharing" })).toBeTruthy();
  });

  it("keeps a second toggle pending when the first one ends", async () => {
    const calls: Array<() => void> = [];
    room.setMicrophone.mockImplementation(() => new Promise<void>((done) => calls.push(done)));
    await live();
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    fireEvent.click(screen.getByRole("button", { name: "Mute microphone" }));
    // The enable ends and the room publishes the microphone, while the disable is still pending.
    room.publishing.microphone = true;
    await act(async () => calls[0]());
    // The next click follows the pending request (off), not the room (on): it turns the microphone on.
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    expect(room.setMicrophone.mock.calls).toEqual([[true], [false], [true]]);
  });

  it.each(["ends", "is refused"])("keeps the request of a third toggle when the first one %s", async (how) => {
    const calls: Array<{ done: () => void; fail: (e: Error) => void }> = [];
    room.setMicrophone.mockImplementation(() => new Promise<void>((done, fail) => calls.push({ done, fail })));
    await live();
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    fireEvent.click(screen.getByRole("button", { name: "Mute microphone" }));
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    // The first enable ends with nothing published: the third toggle (on) is still the request.
    await act(async () => (how === "ends" ? calls[0].done() : calls[0].fail(new Error("NotAllowedError"))));
    expect(screen.getByRole("button", { name: "Mute microphone" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Mute microphone" }));
    expect(room.setMicrophone.mock.calls).toEqual([[true], [false], [true], [false]]);
  });

  it("reads the room's microphone state again after a refused enable", async () => {
    room.setMicrophone.mockRejectedValueOnce(new Error("NotAllowedError")).mockResolvedValue(undefined);
    await live();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    });
    expect(room.setMicrophone).toHaveBeenLastCalledWith(true);
    // The enable ended, so the next click follows the room: its microphone is on, and the click turns it off.
    room.publishing.microphone = true;
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    });
    expect(room.setMicrophone).toHaveBeenLastCalledWith(false);
  });

  it("ignores a stale toggle from a prior session after Rejoin and clears session listeners on loss", async () => {
    const firstToggle: Array<{ done: () => void; fail: (e: Error) => void }> = [];
    room.setMicrophone
      .mockImplementationOnce(() => new Promise<void>((done, fail) => firstToggle.push({ done, fail })))
      .mockImplementation(() => new Promise<void>(() => {}));
    await live();

    // Start toggling mic on in session 1, then lose connection before it settles.
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    end("ended");
    // Dead session was cleared from React state so subscriptions were cleaned up.
    expect(room.listeners.size).toBe(0);

    // Rejoin returns to device-select, then JOIN NOW creates session 2 (with mic published).
    room.lost = false;
    room.publishing.microphone = true;
    fireEvent.click(screen.getByRole("button", { name: "Rejoin" }));
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });

    // Start toggling mic off in session 2 (leaves it pending).
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    expect(room.setMicrophone).toHaveBeenLastCalledWith(false);

    // Now the stale session 1 toggle settles (rejects): must not overwrite session 2's pending/requested state.
    await act(async () => firstToggle[0]!.fail(new Error("disconnected")));
    // Because session 2's toggle (off) is still pending, clicking again asks to turn it back on.
    fireEvent.click(screen.getByRole("button", { name: "Unmute microphone" }));
    expect(room.setMicrophone).toHaveBeenLastCalledWith(true);
  });
});
