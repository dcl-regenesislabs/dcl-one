// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider, useParams } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

const facts = vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
  return { identity: null as { signer: string } | null, guestIdentity: vi.fn<() => Promise<{ signer: string }>>(), lost: false, lossReason: "network" as "network" | "removed" | "ended" | "duplicate", reconnecting: null as "signal" | "all" | null, listeners: new Set<() => void>(), tracks: [] as object[], codec: null as string | null, decodes: false, canDecodeCalls: 0, room: [] as string[], join: vi.fn(), disconnect: vi.fn(async () => {}) };
});
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ identity: facts.identity }) }));
vi.mock("@/data/lib/catalyst/cast-guest", () => ({ guestWatcherIdentity: () => facts.guestIdentity() }));
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
vi.mock("../../components/chrome/SitesLayout", () => ({ default: ({ children }: { children: import("react").ReactNode }) => <>{children}</> }));
vi.mock("@/data/lib/catalyst/cast", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/cast")>()),
  getWatcherToken: async () => ({ url: "wss://livekit.test", token: "jwt", roomId: "room-1", identity: "Ada", placeName: "Test Plaza" }),
}));
vi.mock("./session", async (original) => ({
  ...(await original<typeof import("./session")>()),
  canDecode: () => {
    facts.canDecodeCalls += 1;
    return facts.decodes;
  },
  // Each join has its own identity; `facts.room` is who else the server lists.
  joinCast: facts.join.mockImplementation(async () => {
    const identity = `watch:room:${facts.join.mock.calls.length}`;
    const participantCount = (own?: ReadonlySet<string>) => 1 + facts.room.filter((id) => id !== identity && !own?.has(id)).length;
    return { identity: () => identity, participantCount, undecodable: () => facts.codec, tracks: () => facts.tracks, videoOnAir: () => facts.tracks.length > 0 || facts.codec !== null, onAir: () => true, reconnecting: () => facts.reconnecting, disconnected: () => facts.lost, lossReason: () => facts.lossReason, subscribe: (l: () => void) => (facts.listeners.add(l), () => facts.listeners.delete(l)), canPlaybackAudio: () => true, disconnect: facts.disconnect };
  }),
}));

import { track } from "@/core/lib/telemetry/track";
import { useCastTracks } from "./CastStage";
import LiveCastWatch from "./LiveCastWatch";
import type { CastSession } from "./session";

const WORLD = "stage.dcl.eth";
const LOBBY = { name: `Decentraland Cast from ${WORLD}` };

function open() {
  const Page = () => <LiveCastWatch trackCtx={{ sid: "sid", story: "cast/watch", variant: "live" }} location={WORLD} />;
  return render(<RouterProvider router={createMemoryRouter([{ path: "/", Component: Page }])} />);
}

/** A remote video of the streamer, as the session lists it. */
function video(source: "camera" | "screen_share", facts: { picture?: boolean; stalled?: boolean } = {}) {
  const track = { attach: vi.fn(), detach: vi.fn() };
  return { key: source, identity: "stream:place:uuid", source, muted: false, local: false, stalled: false, picture: true, track, ...facts };
}

/** How many tracks the page has of a session. A hook call in a test's own function fails the file's transform. */
function TrackCount({ session }: { session: CastSession }) {
  return <output>{useCastTracks(session).length}</output>;
}

/** Keeps one LiveCastWatch mounted while the route's `:location` parameter changes. */
function RoutedWatch() {
  const { location = WORLD } = useParams();
  return <LiveCastWatch trackCtx={{ sid: "sid", story: "cast/watch", variant: "live" }} location={location} />;
}

/** The room now has these tracks. */
/** The room changes. The page's effects run first, so each of its listeners is there to hear it. */
async function air(...tracks: object[]) {
  facts.tracks = tracks;
  await act(async () => {});
  act(() => facts.listeners.forEach((l) => l()));
}

const shown = () => [...document.querySelectorAll("video")].map((v) => `${v.dataset.source}${v.hasAttribute("data-unseen") ? " (unseen)" : ""}`);

/** Holds the page's timers from now on. A call of `vi.use…` in a test's own function fails the file's transform. */
function hold() {
  vi.useFakeTimers();
}

/** The joined page loses its room; its timers are held from then on. */
async function lose() {
  await act(async () => {});
  hold();
  facts.lost = true;
  act(() => facts.listeners.forEach((l) => l()));
  facts.lost = false;
}

afterEach(() => {
  cleanup();
  facts.identity = null;
  facts.guestIdentity.mockReset();
  Object.assign(facts, { lost: false, lossReason: "network", reconnecting: null, tracks: [], codec: null, decodes: false, canDecodeCalls: 0, room: [] });
  facts.listeners.clear();
  facts.join.mockClear();
  facts.disconnect.mockClear();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("the Cast watcher page", () => {
  it("starts with the link location in the lobby and updates to the resolved place name after joining", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    open();
    expect(await screen.findByRole("heading", LOBBY)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "JOIN NOW" }));
    fireEvent.click(await screen.findByRole("button", { name: "Leave" }));
    expect(await screen.findByRole("heading", { name: "Decentraland Cast from Test Plaza" })).toBeTruthy();
  });

  it("joins again by itself after a room that was gone before the page listened to it", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    facts.lost = true;
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    expect(await screen.findByText("Reconnecting\u{2026} (1 of 3)")).toBeTruthy();
    expect(screen.queryByText("LIVE")).toBeNull();
  });

  it("keeps the camera until a screen share has its picture, then keeps the share, stalled, with the notice and no LIVE", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    const camera = video("camera");
    const share = video("screen_share", { picture: false });
    facts.tracks = [video("camera", { picture: false })];
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByRole("button", { name: "Leave" });
    expect(screen.queryByText("LIVE")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();

    await air(camera, share);
    expect(shown()).toEqual(["camera", "screen_share (unseen)"]);
    expect(screen.getByText("LIVE")).toBeTruthy();

    const element = document.querySelectorAll("video")[1];
    await air(camera, { ...share, picture: true });
    expect(shown()).toEqual(["screen_share"]);
    expect(document.querySelector("video")).toBe(element);
    expect(share.track.attach).toHaveBeenCalledTimes(1);
    expect(screen.getByText("LIVE")).toBeTruthy();

    await air(camera, { ...share, picture: true, stalled: true });
    expect(shown()).toEqual(["screen_share"]);
    expect(screen.queryByText("LIVE")).toBeNull();
    expect(screen.getByRole("status").textContent).toContain("Reconnecting");
  });

  it("says that the browser cannot play the video, and joins again by itself when the browser has the codec, three times at most", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");

    hold();
    facts.codec = "video/H264";
    await air();
    expect(screen.getByRole("status").textContent).toContain("This browser cannot play the video of this Cast yet");
    expect(screen.queryByText("LIVE")).toBeNull();
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(facts.join).toHaveBeenCalledTimes(1);
    facts.decodes = true;
    await act(() => vi.advanceTimersByTimeAsync(15_000));
    expect(facts.join).toHaveBeenCalledTimes(2);
    expect(facts.disconnect).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Leave" })).toBeTruthy();
    await act(() => vi.advanceTimersByTimeAsync(120_000));
    expect(facts.join).toHaveBeenCalledTimes(4);

    facts.codec = null;
    await air(video("camera"));
    expect(screen.getByText("LIVE")).toBeTruthy();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("counts itself one time when it joins again for the codec and the new room still lists its first connection", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    facts.room = ["watch:room:other"];
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");
    const people = () => screen.getByRole("button", { name: "Participants" }).textContent;
    expect(people()).toBe("2");

    hold();
    Object.assign(facts, { codec: "video/H264", decodes: true, room: ["watch:room:other", "watch:room:1"] });
    await air();
    await act(() => vi.advanceTimersByTimeAsync(15_000));
    expect(facts.join).toHaveBeenCalledTimes(2);
    expect(facts.disconnect).toHaveBeenCalledTimes(1);
    expect(people()).toBe("2");
  });

  it("reads the room again when it starts to listen, for an event that came before", () => {
    const room = { tracks: [] as object[] };
    const early = () => ((room.tracks = [video("camera")]), () => {});
    render(<TrackCount session={{ tracks: () => room.tracks, subscribe: early } as unknown as CastSession} />);
    expect(screen.getByRole("status").textContent).toBe("1");
  });

  it.each([
    { lossReason: "removed", title: "You were removed from this Cast", canRejoin: false },
    { lossReason: "ended", title: "This Cast has ended", canRejoin: true },
    { lossReason: "duplicate", title: "Connected in another tab", canRejoin: true },
  ] as const)(
    "shows \"$title\" on $lossReason, does not auto-rejoin, and offers Join again only when retryable",
    async ({ lossReason, title, canRejoin }) => {
      facts.identity = { signer: "0x" + "ab".repeat(20) };
      open();
      fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
      await screen.findByText("LIVE");

      facts.lossReason = lossReason;
      await lose();
      expect(screen.getByRole("alertdialog", { name: title })).toBeTruthy();
      expect(screen.queryByText(/Reconnecting/)).toBeNull();
      await act(() => vi.advanceTimersByTimeAsync(60_000));
      expect(facts.join).toHaveBeenCalledTimes(1);
      expect(screen.queryAllByRole("button", { name: "Join again" })).toHaveLength(canRejoin ? 1 : 0);
    },
  );

  it("says it reconnects, with no LIVE, while LiveKit restores the whole connection, and stays LIVE while it restores the signal", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    facts.tracks = [video("camera")];
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");

    facts.reconnecting = "signal";
    await air(video("camera"));
    expect(screen.getByText("LIVE")).toBeTruthy();
    expect(screen.queryByRole("status")).toBeNull();

    facts.reconnecting = "all";
    await air(video("camera"));
    await waitFor(() => expect(screen.queryByText("LIVE")).toBeNull());
    expect(screen.getByRole("status").textContent).toContain("Reconnecting");

    facts.reconnecting = null;
    await air(video("camera"));
    await waitFor(() => expect(screen.getByText("LIVE")).toBeTruthy());
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("aborts an in-flight codec retry when the server removes the watcher", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");

    hold();
    Object.assign(facts, { codec: "video/H264", decodes: true });
    await air();
    let aborted = false;
    facts.join.mockImplementationOnce(
      async (_creds: unknown, opts?: { signal?: AbortSignal }) =>
        new Promise((_resolve, reject) => {
          opts?.signal?.addEventListener("abort", () => {
            aborted = true;
            reject(new DOMException("Join cancelled", "AbortError"));
          });
        }),
    );
    await act(() => vi.advanceTimersByTimeAsync(15_000));
    expect(facts.join).toHaveBeenCalledTimes(2);
    expect(aborted).toBe(false);

    facts.lossReason = "removed";
    facts.lost = true;
    act(() => facts.listeners.forEach((l) => l()));
    facts.lost = false;
    expect(aborted).toBe(true);
    expect(screen.getByRole("alertdialog", { name: "You were removed from this Cast" })).toBeTruthy();
  });

  it("gives a join by a click 45 s to answer, and an automatic join 10 s", async () => {
    const bound = vi.spyOn(globalThis, "setTimeout");
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");
    expect(bound).toHaveBeenCalledWith(expect.any(Function), 45_000);
    bound.mockRestore();

    await lose();
    const autoBound = vi.spyOn(globalThis, "setTimeout");
    expect(screen.getByText("Reconnecting\u{2026} (1 of 3)")).toBeTruthy();
    await act(() => vi.advanceTimersByTimeAsync(2_000));
    expect(autoBound).toHaveBeenCalledWith(expect.any(Function), 10_000);
    autoBound.mockRestore();
  });

  it("does not emit cast_watch_lost when unmounting a live session", async () => {
    vi.mocked(track).mockClear();
    facts.disconnect.mockImplementationOnce(async () => {
      // Match sessionOf().disconnect(): settles disconnected synchronously and notifies subscribers.
      facts.lost = true;
      facts.listeners.forEach((l) => l());
    });
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    const { unmount } = open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");

    unmount();

    expect(facts.disconnect).toHaveBeenCalledTimes(1);
    const events = vi.mocked(track).mock.calls.map(([, event]) => event);
    expect(events).not.toContain("cast_watch_lost");
  });

  it("ignores a rejected guestWatcherIdentity after leaving or unmounting", async () => {
    let rejectGuest!: (err: Error) => void;
    facts.guestIdentity.mockImplementationOnce(() => new Promise((_, reject) => (rejectGuest = reject)));
    const { unmount } = open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    unmount();
    await act(async () => rejectGuest(new Error("crypto unavailable")));
    expect(facts.join).not.toHaveBeenCalled();
  });

  it("disconnects the previous session and resets place state when location changes", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    const router = createMemoryRouter([{ path: "/w/:location", Component: RoutedWatch }], {
      initialEntries: [`/w/${WORLD}`],
    });
    const view = render(<RouterProvider router={router} />);
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");
    expect(facts.disconnect).not.toHaveBeenCalled();

    await act(async () => {
      await router.navigate("/w/other.dcl.eth");
    });
    expect(facts.disconnect).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".cast-watch")?.getAttribute("data-location")).toBe("other.dcl.eth");
  });

  it("clears the codec retry interval once all codec retries are spent", async () => {
    facts.identity = { signer: "0x" + "ab".repeat(20) };
    open();
    fireEvent.click(await screen.findByRole("button", { name: "JOIN NOW" }));
    await screen.findByText("LIVE");

    hold();
    Object.assign(facts, { codec: "video/H264", decodes: true });
    await air();
    await act(() => vi.advanceTimersByTimeAsync(45_000));
    expect(facts.join).toHaveBeenCalledTimes(4);
    const callsAfterExhausted = facts.canDecodeCalls;
    await act(() => vi.advanceTimersByTimeAsync(120_000));
    expect(facts.canDecodeCalls).toBe(callsAfterExhausted);
  });
});
