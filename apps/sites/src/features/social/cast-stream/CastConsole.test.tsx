// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

import { CatalystError } from "@/data/lib/catalyst/client";

import CastConsole, { type LiveBindings } from "./CastConsole";
import type { RoomLoss } from "../cast-live/session";
import { MAX_AUTO_REJOINS, type GoLiveFn, type RequestPermissionsFn, type ResolveTokenFn } from "./machine";

const INFO = { placeName: "Test Plaza", placeId: "p1", location: "1,2", isWorld: false };
const CREDENTIALS = { url: "wss://livekit.test", token: "jwt", roomId: "room-1", identity: "Ada" };

function setup(
  opts: {
    requestPermissions?: RequestPermissionsFn;
    resolveToken?: ResolveTokenFn;
    goLive?: GoLiveFn;
    live?: Partial<LiveBindings>;
  } = {},
) {
  const resolveToken = vi.fn<ResolveTokenFn>(opts.resolveToken ?? (async () => ({ info: INFO })));
  const requestPermissions = vi.fn<RequestPermissionsFn>(
    opts.requestPermissions ?? (async () => ({ granted: true })),
  );
  const goLive = vi.fn<GoLiveFn>(opts.goLive ?? (async () => CREDENTIALS));
  // The room's loss, as the page reports it: bound only while live.
  const room: { lose?: (reason: RoomLoss) => void } = {};
  const shareScreen = vi.fn(async () => ({ published: true }));
  const endCast = vi.fn(async () => {});
  const live: LiveBindings = {
    goLive,
    stopShare: vi.fn(),
    bindShareEnded: () => () => {},
    bindConnectionLost: (onLost) => {
      room.lose = onLost;
      return () => {
        room.lose = undefined;
      };
    },
    micOn: true,
    cameraOn: true,
    toggleMicrophone: vi.fn(),
    toggleCamera: vi.fn(),
    audioBlocked: false,
    enableAudio: vi.fn(),
    participants: 1,
    reconnecting: false,
    ...opts.live,
  };
  const Page = () => (
    <CastConsole
      trackCtx={{ sid: "sid", story: "cast/stream", variant: "live" }}
      token="stream-key"
      resolveToken={resolveToken}
      requestPermissions={requestPermissions}
      shareScreen={shareScreen}
      endCast={endCast}
      track={vi.fn()}
      live={live}
    />
  );
  const router = createMemoryRouter([{ path: "/cast/s/:token", Component: Page }], {
    initialEntries: ["/cast/s/stream-key"],
  });
  const { container } = render(
    <QueryClientProvider client={new QueryClient()}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { container, requestPermissions, goLive, shareScreen, endCast, live, room };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("the Cast speaker page", () => {
  it("joins the room from one click on the visible JOIN NOW", async () => {
    const { container, requestPermissions, goLive } = setup();
    const join = await screen.findByRole("button", { name: "JOIN NOW" });
    fireEvent.change(screen.getByLabelText("Your name"), { target: { value: "Ada" } });
    fireEvent.click(join);

    await waitFor(() => expect(goLive).toHaveBeenCalledTimes(1));
    expect(requestPermissions).toHaveBeenCalledTimes(1);
    expect(goLive.mock.calls[0]![0]).toMatchObject({ token: "stream-key", identity: "Ada" });
    expect(await screen.findByRole("button", { name: "Leave stream" })).toBeTruthy();
    expect(screen.getByText("LIVE")).toBeTruthy();
    // The design is the whole UI: no second, unstyled set of controls.
    expect(container.querySelector(".cast-console__controls")).toBeNull();
  });

  it("retries blocked access from the toast and then joins without another click", async () => {
    let granted = false;
    const { goLive } = setup({ requestPermissions: async () => ({ granted }) });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    const retry = await screen.findByRole("button", { name: "Retry" });
    expect(goLive).not.toHaveBeenCalled();

    granted = true;
    fireEvent.click(retry);
    await waitFor(() => expect(goLive).toHaveBeenCalledTimes(1));
  });

  it("drives the screen share, microphone, camera and leave from the live controls", async () => {
    const { shareScreen, endCast, live } = setup();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));

    fireEvent.click(await screen.findByRole("button", { name: "Share screen" }));
    await waitFor(() => expect(shareScreen).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("button", { name: "Stop sharing" })).toBeTruthy();

    fireEvent.click(screen.getByRole("button", { name: "Mute microphone" }));
    expect(live.toggleMicrophone).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Turn camera off" }));
    expect(live.toggleCamera).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "Leave stream" }));
    await waitFor(() => expect(endCast).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Your cast has ended")).toBeTruthy();
  });

  it("does not offer Rejoin after Leave stream, and offers Rejoin back to the lobby after a disconnect", async () => {
    const { goLive } = setup();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    fireEvent.click(await screen.findByRole("button", { name: "Leave stream" }));
    expect(await screen.findByText("Your cast has ended")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Rejoin" })).toBeNull();
    expect(goLive).toHaveBeenCalledTimes(1);

    cleanup();
    let lost = (_reason: RoomLoss) => {};
    const disconnected = setup({ live: { bindConnectionLost: (onLost) => ((lost = onLost), () => {}) } });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });
    // Exhaust automatic network rejoins so the page lands on the ended disconnect card.
    for (let i = 0; i < MAX_AUTO_REJOINS; i++) {
      act(() => lost("network"));
      await screen.findByRole("button", { name: "Leave stream" });
    }
    act(() => lost("network"));
    fireEvent.click(await screen.findByRole("button", { name: "Rejoin" }));
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await waitFor(() => expect(disconnected.goLive).toHaveBeenCalledTimes(2 + MAX_AUTO_REJOINS));
  });

  it.each([
    { error: new Error("could not establish pc connection"), words: "Try again in a moment." },
    { error: new CatalystError("Catalyst returned 502 Bad Gateway", "u", 502), words: "Try again in a moment." },
    { error: new CatalystError("You are banned from this scene", "u", 403, true), words: "You are banned from this scene" },
    // The browser gave no device: another try alone changes nothing, so the notice says what to do.
    { error: new DOMException("The request is not allowed", "NotAllowedError"), words: "Allow access to your camera and microphone, then retry to continue." },
    { error: new Error("Permission denied by system"), words: "Allow access to your camera and microphone, then retry to continue." },
    { error: new DOMException("Requested device not found", "NotFoundError"), words: "No camera or microphone was found, or another app uses it. Connect one or close that app, then retry." },
    { error: new DOMException("Could not start video source", "NotReadableError"), words: "No camera or microphone was found, or another app uses it. Connect one or close that app, then retry." },
  ])("says of a join that failed \"$words\", keeps the error's text for the console, and Retry joins", async ({ error, words }) => {
    const said = vi.spyOn(console, "warn").mockImplementation(() => {});
    const { goLive } = setup();
    goLive.mockRejectedValueOnce(error);
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    const notice = (await screen.findByText("Could not join the cast")).closest('[role="status"]');
    expect(notice?.textContent).toContain(words);
    if (words !== "Try again in a moment.") expect(notice?.textContent).not.toContain("Try again in a moment.");
    if (words !== error.message) expect(notice?.textContent).not.toContain(error.message);
    expect(said).toHaveBeenCalledWith("Cast join failed:", expect.stringContaining(error.message));
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "Leave stream" })).toBeTruthy();
  });

  it.each([
    { reason: "removed", title: "You were removed from this Cast", rejoin: 0 },
    { reason: "ended", title: "This Cast has ended", rejoin: 1 },
    { reason: "duplicate", title: "Connected in another tab", rejoin: 1 },
    { reason: "network", title: "Your cast was disconnected", rejoin: 1 },
  ] as const)("ends a room that went away ($reason) with \"$title\" and $rejoin Rejoin", async ({ reason, title, rejoin }) => {
    let lost = (_reason: RoomLoss) => {};
    setup({ live: { bindConnectionLost: (onLost) => ((lost = onLost), () => {}) } });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });
    if (reason === "network") {
      for (let i = 0; i < MAX_AUTO_REJOINS; i++) {
        act(() => lost("network"));
        await screen.findByRole("button", { name: "Leave stream" });
      }
    }
    act(() => lost(reason));
    const card = screen.getByRole("alertdialog", { name: title });
    expect(screen.queryAllByRole("button", { name: "Rejoin" })).toHaveLength(rejoin);
    // The card names Rejoin only beside its button, and says what it does.
    expect(card.textContent?.includes("Rejoin checks your stream link and opens its lobby.")).toBe(rejoin === 1);
  });

  it("says plain words of a link check that failed, keeps the error's text for the console, and Retry opens the lobby", async () => {
    const said = vi.spyOn(console, "warn").mockImplementation(() => {});
    let fail = true;
    setup({
      resolveToken: async () => {
        if (fail) throw new CatalystError("Cast request failed: Failed to fetch", "u");
        return { info: INFO };
      },
    });
    const card = await screen.findByRole("alertdialog", { name: "Could not open this stream link" });
    expect(card.textContent).toContain("Try again in a moment.");
    expect(card.textContent).not.toContain("Failed to fetch");
    expect(said).toHaveBeenCalledWith("Cast link check failed:", "Cast request failed: Failed to fetch");
    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "JOIN NOW" })).toBeTruthy();
  });

  it.each([
    { error: new CatalystError("Stream access has expired", "u", 401, true), words: "Stream access has expired. Stream links" },
    { error: new CatalystError("Catalyst returned 404 Not Found", "u", 404), words: "Invalid streaming key. Stream links" },
    { error: new TypeError("x is undefined"), words: "Invalid streaming key. Stream links" },
  ])("says of a key that is not good the server's own words, or plain words: $words", async ({ error, words }) => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const { container } = setup({ resolveToken: async () => Promise.reject(error) });
    await waitFor(() => expect(container.textContent).toContain(words));
    if (!words.startsWith(error.message)) expect(container.textContent).not.toContain(error.message);
  });

  it("tells the streamer, without LIVE, that the viewers do not receive the Cast while it reconnects", async () => {
    setup({ live: { reconnecting: true } });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });
    expect(screen.getByText(/Viewers cannot see or hear you until the connection is back/).closest('[role="status"]')).not.toBeNull();
    expect(screen.queryByText("LIVE")).toBeNull();
  });
});

describe("the Cast speaker page while live", () => {
  it("says the room is reconnecting and what is wrong with a device, which can be dismissed", async () => {
    const dismissDeviceError = vi.fn();
    setup({
      live: {
        reconnecting: true,
        deviceError: { title: "Microphone unavailable", message: "Your browser is blocking the microphone." },
        dismissDeviceError,
      },
    });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    expect(await screen.findByText("Reconnecting\u{2026}")).toBeTruthy();
    expect(screen.getByText("Microphone unavailable")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(dismissDeviceError).toHaveBeenCalledTimes(1);
  });

  it("rejoins a lost room, and tells a streamer who was sharing to share again", async () => {
    let rejoined: (c: typeof CREDENTIALS) => void = () => {};
    const { goLive, shareScreen, room } = setup({
      goLive: vi
        .fn<GoLiveFn>()
        .mockResolvedValueOnce(CREDENTIALS)
        .mockImplementationOnce(() => new Promise((resolve) => (rejoined = resolve))),
    });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    fireEvent.click(await screen.findByRole("button", { name: "Share screen" }));
    await screen.findByRole("button", { name: "Stop sharing" });

    act(() => room.lose?.("network"));
    expect(await screen.findByText("Reconnecting your cast\u{2026}")).toBeTruthy();
    expect(screen.getByText(/Your screen share stopped: share it again/)).toBeTruthy();
    expect(goLive).toHaveBeenCalledTimes(2);

    await act(async () => rejoined(CREDENTIALS));
    expect(await screen.findByText("Your screen share stopped")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Leave stream" })).toBeTruthy();
    // The toast's own action shares again, and the notice goes with it.
    const again = screen.getAllByRole("button", { name: "Share screen" }).find((b) => b.className.includes("toastaction"));
    fireEvent.click(again!);
    await waitFor(() => expect(shareScreen).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(screen.queryByText("Your screen share stopped")).toBeNull());
  });

  it("lets the streamer leave while a rejoin is under way", async () => {
    const { endCast, room } = setup({
      goLive: vi
        .fn<GoLiveFn>()
        .mockResolvedValueOnce(CREDENTIALS)
        .mockImplementationOnce(() => new Promise(() => {})),
    });
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });
    act(() => room.lose?.("network"));
    const rejoin = await screen.findByText("Reconnecting your cast\u{2026}");
    expect(rejoin.textContent).not.toContain("screen share");
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));
    await waitFor(() => expect(endCast).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Your cast has ended")).toBeTruthy();
  });

  it("ends a streamer the room removed as closed, with no way to rejoin the old link", async () => {
    const { goLive, room } = setup();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave stream" });
    act(() => room.lose?.("removed"));
    expect(await screen.findByText("You were removed from this Cast")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Rejoin" })).toBeNull();
    expect(goLive).toHaveBeenCalledTimes(1);
  });
});
