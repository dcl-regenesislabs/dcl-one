// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

const auth = vi.hoisted(() => ({ identity: null as unknown }));
vi.mock("@/data/lib/auth/context", () => ({
  useAuth: () => ({ identity: auth.identity, isConnected: Boolean(auth.identity) }),
}));
const signIn = vi.hoisted(() => ({ openSignIn: vi.fn(), real: undefined as undefined | ((...args: never[]) => unknown) }));
vi.mock("../components/auth/signin-store", async (original) => {
  const real = await original<typeof import("../components/auth/signin-store")>();
  signIn.real = real.openSignIn as never;
  return { ...real, openSignIn: signIn.openSignIn };
});
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
const http = vi.hoisted(() => ({ signedGetJSON: vi.fn(), postJSON: vi.fn() }));
vi.mock("@/data/lib/catalyst/client", async (actual) => ({
  ...(await actual<typeof import("@/data/lib/catalyst/client")>()),
  signedGetJSON: http.signedGetJSON,
  postJSON: http.postJSON,
}));
vi.mock("@/data/lib/catalyst/places/events", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/places/events")>()),
  fetchEvents: vi.fn(),
  fetchEvent: vi.fn(),
}));
vi.mock("@/data/lib/catalyst/jump/place-lookup", () => ({ loadJumpPlace: vi.fn() }));
vi.mock("@/data/lib/catalyst/places/event-management", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/places/event-management")>()),
  loadAllOwnedEvents: vi.fn(),
}));

import type { AuthIdentity } from "@/data/lib/auth/types";
import { CatalystError } from "@/data/lib/catalyst/client";
import { track } from "@/core/lib/telemetry/track";
import { loadJumpPlace } from "@/data/lib/catalyst/jump/place-lookup";
import { fetchEvent, fetchEvents, type Event } from "@/data/lib/catalyst/places/events";
import { loadAllOwnedEvents, type ManagedEvent } from "@/data/lib/catalyst/places/event-management";
import type { DetectedPlatform } from "../download/options";
import { columnsFor, EventsView } from "./EventsView";
import { eventRecord } from "./fixtures";

const DESKTOP: DetectedPlatform = { kind: "desktop", os: "macos", arch: "arm64" } as DetectedPlatform;
const HOUR = 3_600_000;

function soon(id: string, name: string, hours = 2): Event {
  const start = new Date(Date.now() + hours * HOUR).toISOString();
  const finish = new Date(Date.now() + (hours + 1) * HOUR).toISOString();
  return eventRecord({ id, name, start_at: start, next_start_at: start, finish_at: finish, next_finish_at: finish });
}

let calendar: Event[];
let upcoming: Event[];
let live: Event[];

function setup(path: string, platform: DetectedPlatform = DESKTOP, pageOrigin = "https://example.org") {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const router = createMemoryRouter(
    [
      {
        path: "/events",
        element: <EventsView sid="sid" platform={platform} origin="https://example.org" pageOrigin={pageOrigin} initial={null} />,
      },
    ],
    { initialEntries: [path] },
  );
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  );
  return { router, user: userEvent.setup(), client };
}

// Local midday keeps soon(-0.5) and soon(3) on today's column in any TZ; only Date is faked so RTL polling runs.
const NOW = new Date(2026, 10, 19, 12);

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(NOW);
  auth.identity = null;
  calendar = [soon("cal", "Poker Night")];
  upcoming = [soon("up", "Watch Party", 1)];
  live = [];
  vi.mocked(fetchEvents).mockImplementation(async (params) => {
    if (params?.list === "live") return { data: live, total: live.length };
    if (params?.list === "upcoming") return { data: upcoming, total: upcoming.length };
    // A dated read asks for one-time and recurring events apart.
    const rows = params?.recurrent === undefined ? calendar : calendar.filter((event) => Boolean(event.recurrent) === params.recurrent);
    return { data: rows, total: rows.length };
  });
  vi.mocked(fetchEvent).mockImplementation(async (id) => {
    const found = [...calendar, ...upcoming].find((event) => event.id === id);
    if (!found) throw new CatalystError("missing", "/events", 404);
    return found;
  });
  vi.mocked(loadJumpPlace).mockResolvedValue(null);
  http.signedGetJSON
    .mockReset()
    .mockResolvedValue({ ok: true, data: [{ id: "up", name: "Watch Party", attending: false }] });
  http.postJSON.mockReset();
  // afterEach resets every mock, so the spy gets the real sign-in back here.
  signIn.openSignIn.mockImplementation(signIn.real!);
  // Creator faces: no profiles unless a test says otherwise, and never the real network.
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => Response.json([])),
  );
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const FACE = "https://profile-images.decentraland.org/entities/bafyface/face.png";
const profilesReply = (address: string) =>
  Response.json([{ avatars: [{ ethAddress: address, name: "OtoLam", avatar: { snapshots: { face256: FACE } } }] }]);

describe("EventsView", () => {
  describe("when nothing is live", () => {
    it("should show Genesis Plaza alone in Live Now even with the minimum set to zero", async () => {
      setup("/events?minUsers=0");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getAllByRole("article")).toHaveLength(1);
      expect(within(section).getByRole("link", { name: "Genesis Plaza" }).getAttribute("href")).toBe("/events?minUsers=0&position=0%2C0");
      expect(within(section).getByText(/Decentraland Foundation/)).toBeTruthy();
    });

    it("should show the fallback without the LIVE badge or a player count", async () => {
      setup("/events");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByRole("link", { name: "Genesis Plaza" })).toBeTruthy();
      expect(within(section).queryByText("LIVE")).toBeNull();
      expect(within(section).queryByText(/online$/)).toBeNull();
    });

    it("should let the visitor jump in to Genesis Plaza at 0,0", async () => {
      setup("/events");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByRole("link", { name: "Jump in: Genesis Plaza" }).getAttribute("href")).toMatch(/\/play\/\?position=0%2C0$/);
    });

    it("should count nothing live although Genesis Plaza opens the rail", async () => {
      setup("/events");
      await screen.findByRole("link", { name: "Genesis Plaza" });
      await waitFor(() =>
        expect(vi.mocked(track)).toHaveBeenCalledWith("lp_whatson_viewed", expect.objectContaining({ live_count: 0 }), expect.anything()),
      );
    });

    it("should mark empty days", async () => {
      setup("/events");
      expect(await screen.findAllByText("No events this day.")).not.toHaveLength(0);
    });

    it("should link to the event hosting article on the site", async () => {
      setup("/events");
      expect((await screen.findByRole("link", { name: "Learn More" })).getAttribute("href")).toBe(
        "/blog/about-decentraland/how-to-make-and-run-an-event-in-decentraland",
      );
    });
  });

  describe("when the live feed is unavailable", () => {
    beforeEach(() => {
      vi.mocked(fetchEvents).mockImplementation(async (params) => {
        if (params?.list === "live") throw new CatalystError("down", "/events", 503);
        return { data: calendar, total: calendar.length };
      });
    });

    it("should keep All Events and show Genesis Plaza in Live Now once the read has failed", async () => {
      setup("/events");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getAllByRole("article")).toHaveLength(1);
      expect(within(section).getByRole("link", { name: "Genesis Plaza" })).toBeTruthy();
      expect(within(section).getByRole("link", { name: "Jump in: Genesis Plaza" }).getAttribute("href")).toMatch(/\/play\/\?position=0%2C0$/);
      expect(screen.getByRole("heading", { name: "All Events" })).toBeTruthy();
    });

    it("should count nothing live", async () => {
      setup("/events");
      await waitFor(() =>
        expect(vi.mocked(track)).toHaveBeenCalledWith("lp_whatson_viewed", expect.objectContaining({ live_count: 0 }), expect.anything()),
      );
    });
  });

  describe("when the live read has not settled", () => {
    let answerLive: (result: { data: Event[]; total: number }) => void;
    beforeEach(() => {
      vi.mocked(fetchEvents).mockImplementation(async (params) => {
        if (params?.list === "live") {
          return new Promise<Awaited<ReturnType<typeof fetchEvents>>>((resolve) => {
            answerLive = resolve;
          });
        }
        return { data: calendar, total: calendar.length };
      });
    });

    it("should reserve the Live Now section until the empty response selects Genesis Plaza", async () => {
      setup("/events");
      await screen.findByRole("heading", { name: "All Events" });
      await waitFor(() => expect(fetchEvents).toHaveBeenCalledWith(expect.objectContaining({ list: "live" }), expect.anything()));
      const section = screen.getByRole("region", { name: "Live Now", busy: true });
      expect(within(section).queryByRole("link")).toBeNull();
      expect(within(section).queryByRole("button")).toBeNull();
      await act(async () => answerLive({ data: [], total: 0 }));
      expect(await within(section).findByRole("link", { name: "Genesis Plaza" })).toBeTruthy();
      expect(section.getAttribute("aria-busy")).toBe("false");
    });
  });

  describe("when an active event has no connected players", () => {
    beforeEach(() => {
      live = [{ ...soon("quiet", "Quiet Concert", -1), live: true, connected_addresses: [], x: 1, y: 95 }];
    });

    it("should show Genesis Plaza instead of the event at the default minimum", async () => {
      setup("/events");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByRole("link", { name: "Genesis Plaza" })).toBeTruthy();
      expect(within(section).queryByRole("link", { name: "Quiet Concert" })).toBeNull();
    });

    it("should show just the live event and its zero count with a zero minimum", async () => {
      setup("/events?minUsers=0");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getAllByRole("article")).toHaveLength(1);
      expect(within(section).getByRole("link", { name: "Quiet Concert" }).getAttribute("href")).toContain("id=quiet");
      expect(within(section).getByText("0 online")).toBeTruthy();
      expect(within(section).getByRole("link", { name: "Jump in: Quiet Concert" }).getAttribute("href")).toMatch(/\/play\/\?position=1%2C95$/);
    });

    it("should keep the event's launch destination on Android", async () => {
      setup("/events?minUsers=0", { kind: "mobile", os: "android" });
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByRole("link", { name: "Jump in: Quiet Concert" }).getAttribute("href")).toMatch(/^intent:\/\/open\?position=1%2C95#Intent;/);
    });

    it("should tell how long ago the event started", async () => {
      setup("/events?minUsers=0");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByText("Started 1 hr. ago")).toBeTruthy();
    });
  });

  describe("when live events sit below a raised minimum", () => {
    beforeEach(() => {
      live = [
        { ...soon("busy", "Busy Party", -1), live: true, connected_addresses: ["0x1", "0x2", "0x3", "0x4", "0x5", "0x6"] },
        { ...soon("quiet", "Quiet Concert", -1), live: true, connected_addresses: [] },
      ];
    });

    it("should show Genesis Plaza alone at minUsers=10", async () => {
      setup("/events?minUsers=10");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getByRole("link", { name: "Genesis Plaza" })).toBeTruthy();
      expect(within(section).getAllByRole("article")).toHaveLength(1);
      expect(within(section).queryByRole("link", { name: "Busy Party" })).toBeNull();
      await waitFor(() =>
        expect(vi.mocked(track)).toHaveBeenCalledWith("lp_whatson_viewed", expect.objectContaining({ live_count: 0 }), expect.anything()),
      );
    });

    it("should show only the qualifying event, live, without Genesis Plaza at the default minimum", async () => {
      setup("/events");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      expect(within(section).getAllByRole("article")).toHaveLength(1);
      expect(within(section).getByRole("link", { name: "Busy Party" })).toBeTruthy();
      expect(within(section).getByText("LIVE")).toBeTruthy();
      expect(within(section).queryByRole("link", { name: "Genesis Plaza" })).toBeNull();
      await waitFor(() =>
        expect(vi.mocked(track)).toHaveBeenCalledWith("lp_whatson_viewed", expect.objectContaining({ live_count: 1 }), expect.anything()),
      );
    });
  });

  describe("when a live event's start is long past, ahead or missing", () => {
    beforeEach(() => {
      live = [
        { ...soon("marathon", "Marathon", -72), live: true, connected_addresses: [] },
        { ...soon("ahead", "Clock Ahead", 1), live: true, connected_addresses: [] },
        { ...soon("unknown", "No Start", -1), start_at: null, next_start_at: null, live: true, connected_addresses: [] },
      ];
    });

    it("should count a long run in days and show no start time for a future or missing start", async () => {
      setup("/events?minUsers=0");
      const section = await screen.findByRole("region", { name: "Live Now", busy: false });
      const card = (title: string) => within(section).getByRole("link", { name: title }).closest("article")!;
      expect(within(card("Marathon")).getByText("Started 3 days ago")).toBeTruthy();
      expect(within(card("Clock Ahead")).queryByText(/^Started|^Just started/)).toBeNull();
      expect(within(card("No Start")).queryByText(/^Started|^Just started/)).toBeNull();
    });
  });

  describe("when paging through days", () => {
    describe("and the window starts today", () => {
      it("should keep the day window in the URL and page back to today", async () => {
        const { router, user } = setup("/events");
        const previous = await screen.findByRole("button", { name: "Navigate to previous dates" });
        expect((previous as HTMLButtonElement).disabled).toBe(true);
        await user.click(screen.getByRole("button", { name: "Navigate to next dates" }));
        expect(router.state.location.search).toBe("?day=4");
        expect((screen.getByRole("button", { name: "Navigate to previous dates" }) as HTMLButtonElement).disabled).toBe(
          false,
        );
        await user.click(screen.getByRole("button", { name: "Navigate to previous dates" }));
        expect(router.state.location.search).toBe("");
      });
    });

    describe("and the URL offset is beyond a year ahead", () => {
      it("should stop paging forward a year ahead and clamp the offset in the URL", async () => {
        const { router, user } = setup("/events?day=999");
        const next = await screen.findByRole("button", { name: "Navigate to next dates" });
        expect((next as HTMLButtonElement).disabled).toBe(true);
        await user.click(screen.getByRole("button", { name: "Navigate to previous dates" }));
        expect(router.state.location.search).toBe("?day=361");
        expect((screen.getByRole("button", { name: "Navigate to next dates" }) as HTMLButtonElement).disabled).toBe(false);
        await user.click(screen.getByRole("button", { name: "Navigate to next dates" }));
        expect(router.state.location.search).toBe("?day=365");
      });
    });
  });

  describe("when a member is signed in", () => {
    beforeEach(() => {
      auth.identity = { signer: "0xAB" } as unknown as AuthIdentity;
    });

    it("should offer All Events and My Events as link tabs, the current one selected", async () => {
      const { router, user } = setup("/events");
      const views = await screen.findByRole("tablist", { name: "Events views" });
      expect(within(views).getByRole("tab", { name: "All Events" }).getAttribute("aria-selected")).toBe("true");
      const mine = within(views).getByRole("tab", { name: "My Events" });
      expect(mine.getAttribute("href")).toBe("/events?tab=my");
      await user.click(mine);
      expect(router.state.location.search).toBe("?tab=my");
    });

    describe("and they click Remind me", () => {
      beforeEach(async () => {
        http.postJSON.mockResolvedValue({ ok: true });
        const { user } = setup("/events");
        const button = await screen.findByRole("button", { name: "Remind me: Watch Party" });
        await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
        await user.click(button);
      });

      it("should save the reminder", async () => {
        await waitFor(() => expect(http.postJSON).toHaveBeenCalled());
      });

      it("should not send them to sign in", () => {
        expect(signIn.openSignIn).not.toHaveBeenCalled();
      });
    });

    describe("and a reminder write fails", () => {
      let fail: (error: Error) => void;

      beforeEach(() => {
        fail = () => {};
        http.postJSON.mockReturnValueOnce(new Promise((_, reject) => (fail = reject)));
      });

      it("should roll the reminder back and say so", async () => {
        const { user } = setup("/events");
        const button = await screen.findByRole("button", { name: "Remind me: Watch Party" });
        await waitFor(() => expect((button as HTMLButtonElement).disabled).toBe(false));
        await user.click(button);
        await waitFor(() => expect(button.getAttribute("aria-pressed")).toBe("true"));
        await act(async () => fail(new Error("401")));
        await waitFor(() => expect(button.getAttribute("aria-pressed")).toBe("false"));
        expect(await screen.findByText("Couldn't update your reminder. Try again.")).toBeTruthy();
      });
    });
  });

  describe("when the visitor is signed out", () => {
    it("should show the section title instead of the views", async () => {
      setup("/events");
      expect(await screen.findByRole("heading", { name: "All Events" })).toBeTruthy();
      expect(screen.queryByRole("tablist", { name: "Events views" })).toBeNull();
    });

    describe("and they click Remind me", () => {
      let assign: ReturnType<typeof vi.fn>;

      beforeEach(async () => {
        const { user } = setup("/events");
        const button = await screen.findByRole("button", { name: "Remind me: Watch Party" });
        assign = vi.fn();
        vi.stubGlobal("location", { origin: "https://example.org", pathname: "/events", search: "?tab=all", hash: "", assign });
        await user.click(button);
        vi.unstubAllGlobals();
      });

      it("should send them to the sign-in page, to come back here", () => {
        expect(assign).toHaveBeenCalledWith("/auth/login?redirectTo=%2Fevents%3Ftab%3Dall");
      });

      it("should read nothing signed", () => {
        expect(http.signedGetJSON).not.toHaveBeenCalled();
      });

      it("should write nothing", () => {
        expect(http.postJSON).not.toHaveBeenCalled();
      });
    });
  });

  describe("when the upcoming read settles after the page renders", () => {
    let release: () => void;

    beforeEach(() => {
      release = () => {};
      const gate = new Promise<void>((resolve) => (release = resolve));
      vi.mocked(fetchEvents).mockImplementation(async (params) => {
        if (params?.list === "upcoming") {
          await gate;
          return { data: upcoming, total: upcoming.length };
        }
        return { data: params?.list === "live" ? [] : calendar, total: 0 };
      });
    });

    it("should report the page view once, after the reads settle, with their counts", async () => {
      setup("/events");
      await screen.findByRole("heading", { name: "All Events" });
      expect(vi.mocked(track).mock.calls.filter(([name]) => name === "lp_whatson_viewed")).toHaveLength(0);
      release();
      await waitFor(() =>
        expect(vi.mocked(track)).toHaveBeenCalledWith(
          "lp_whatson_viewed",
          { live_count: 0, upcoming_count: 1, filter: null, search: null },
          expect.anything(),
        ),
      );
      expect(vi.mocked(track).mock.calls.filter(([name]) => name === "lp_whatson_viewed")).toHaveLength(1);
    });
  });

  describe("when the calendar is unavailable", () => {
    let fail: boolean;

    beforeEach(() => {
      fail = true;
      vi.mocked(fetchEvents).mockImplementation(async (params) => {
        if (params?.list === "active" && fail) throw new CatalystError("down", "/events", 502);
        return { data: params?.list === "active" ? calendar : [], total: 0 };
      });
    });

    it("should say so with a Retry that reads it again", async () => {
      const { user } = setup("/events");
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toContain("Events are temporarily unavailable.");
      fail = false;
      await user.click(within(alert).getByRole("button", { name: "Retry" }));
      await waitFor(() => expect(screen.queryByRole("alert")).toBeNull());
      expect((await screen.findAllByRole("link", { name: "Poker Night" })).length).toBeGreaterThan(0);
    });
  });

  describe("when a card is clicked", () => {
    it("should open its detail in the URL and close it with Escape", async () => {
      const { router, user } = setup("/events");
      const [card] = await screen.findAllByRole("link", { name: "Watch Party" });
      await user.click(card!);
      expect(router.state.location.search).toBe("?id=up");
      const dialog = await screen.findByRole("dialog", { name: "Watch Party" });
      expect(within(dialog).getByText("Cards and chips.")).toBeTruthy();
      // The native dialog keeps focus inside in a browser; jsdom does not move it, so Escape goes to the dialog.
      fireEvent.keyDown(dialog, { key: "Escape" });
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(router.state.location.search).toBe("");
      expect(router.state.historyAction).toBe("POP");
    });
  });

  describe("when the URL deep-links an event", () => {
    describe("and the service knows it", () => {
      it("should return to the same calendar day when the back control has no list entry", async () => {
        const { router, user } = setup("/events?id=cal&day=4");
        const dialog = await screen.findByRole("dialog", { name: "Poker Night" });
        await user.click(within(dialog).getByRole("button", { name: "Back to Events" }));
        await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
        expect(router.state.location.search).toBe("?day=4");
        expect(router.state.historyAction).toBe("REPLACE");
      });

      it("should open it in the shared modal dialog, which keeps focus inside natively", async () => {
        setup("/events?id=cal");
        const dialog = await screen.findByRole("dialog", { name: "Poker Night" });
        expect(dialog.tagName).toBe("DIALOG");
        expect(dialog.getAttribute("data-layout")).toBe("detail");
        expect(dialog.hasAttribute("open")).toBe(true);
      });
    });

    describe("and the service does not know it", () => {
      it("should close the deep link and keep the other parameters", async () => {
        const { router } = setup("/events?id=missing&day=4");
        await waitFor(() => expect(router.state.location.search).toBe("?day=4"));
        expect(screen.queryByRole("dialog")).toBeNull();
      });
    });

    describe("and the events service is down", () => {
      beforeEach(() => {
        vi.mocked(fetchEvent).mockRejectedValue(new CatalystError("down", "/events", 503));
      });

      it("should keep the deep link in the URL without opening a dialog", async () => {
        const { router } = setup("/events?id=cal");
        await screen.findByRole("heading", { name: "All Events" });
        await waitFor(() => expect(fetchEvent).toHaveBeenCalled());
        expect(router.state.location.search).toBe("?id=cal");
        expect(screen.queryByRole("dialog")).toBeNull();
      });
    });
  });

  describe("when the URL deep-links a place", () => {
    beforeEach(() => {
      vi.mocked(loadJumpPlace).mockResolvedValue({
        title: "Genesis Plaza",
        description: "Spawn point.",
        image: null,
        base_position: "-3,-2",
        owner: null,
        contact_name: "Decentraland Foundation",
        user_count: 11,
        world: false,
        world_name: null,
      });
    });

    it("should let a visitor return from the Live Now place to the Events list", async () => {
      vi.mocked(fetchEvents).mockResolvedValue({ data: [], total: 0 });
      const { router, user } = setup("/events?day=2");
      await user.click(await screen.findByRole("link", { name: "Genesis Plaza" }));
      const dialog = await screen.findByRole("dialog", { name: "Genesis Plaza" });
      expect(router.state.location.search).toContain("position=0%2C0");
      await user.click(within(dialog).getByRole("button", { name: "Back to Events" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(router.state.location.search).toBe("?day=2");
      expect(router.state.historyAction).toBe("POP");
    });

    it("should open it at the parcel it names", async () => {
      setup("/events?position=0,0");
      const dialog = await screen.findByRole("dialog", { name: "Genesis Plaza" });
      expect(within(dialog).getByText("(0,0)")).toBeTruthy();
      expect(within(dialog).getByText("11 people here now")).toBeTruthy();
    });
  });

  describe("when sections share a creator with a profile face", () => {
    const wallet = "0x1111111111111111111111111111111111111111";
    let fetchMock: Mock<() => Promise<Response>>;

    beforeEach(() => {
      fetchMock = vi.fn(async () => profilesReply(wallet));
      vi.stubGlobal("fetch", fetchMock);
      calendar = [soon("cal", "Poker Night"), soon("cal2", "Dance Night", 3)];
    });

    it("should fetch the face for the detail and leave the calendar bylines as text", async () => {
      setup("/events?id=cal");
      const dialog = await screen.findByRole("dialog", { name: "Poker Night" });
      await waitFor(() => expect(dialog.querySelector('img[src*="/profile-images/entities/bafyface/face.png"]')).toBeTruthy());
      const other = (await screen.findByRole("link", { name: "Dance Night" })).closest("article")!;
      expect(within(other).getByRole("link", { name: "OtoLam" })).toBeTruthy();
      expect(other.querySelector('img[src*="/profile-images/"]')).toBeNull();
      expect(fetchMock).toHaveBeenCalledOnce();
      expect(JSON.parse(String((fetchMock.mock.calls[0] as unknown as [string, RequestInit])[1].body))).toEqual({
        ids: [wallet],
      });
    });
  });

  describe("when the profile read fails", () => {
    beforeEach(() => {
      vi.stubGlobal(
        "fetch",
        vi.fn(async () => new Response("down", { status: 502 })),
      );
    });

    it("should keep the creator's name in the calendar without requesting an avatar", async () => {
      setup("/events");
      const card = (await screen.findByRole("link", { name: "Poker Night" })).closest("article")!;
      expect(within(card).getByRole("link", { name: "OtoLam" })).toBeTruthy();
      expect(card.querySelector('img[src*="/profile-images/"]')).toBeNull();
      expect(fetch).not.toHaveBeenCalled();
    });
  });
});

describe("when calendar occupancy is available or unknown", () => {
  describe.each([
    { connected: undefined, expected: null, state: "missing" },
    { connected: null, expected: null, state: "null" },
    { connected: [], expected: "0 online", state: "known zero" },
    {
      connected: ["0xABC", "0xabc", "0xDEF"],
      expected: "2 online",
      state: "known distinct users",
    },
  ])("and a live event has $state occupancy", ({ connected, expected }) => {
    beforeEach(() => {
      calendar = [
        {
          ...soon("occupancy", "Occupancy check", -0.5),
          live: true,
          total_attendees: 26,
          connected_addresses: connected,
        } as Event,
      ];
    });

    it("should use it without substituting registrations", async () => {
      setup("/events");
      const title = await screen.findByRole("link", {
        name: "Occupancy check",
      });
      const card = title.closest("article")!;
      expect(within(card).getByText("LIVE")).toBeTruthy();
      expect(within(card).queryByText("26 online")).toBeNull();
      if (expected) expect(within(card).getByText(expected)).toBeTruthy();
      else expect(within(card).queryByText(/online$/)).toBeNull();
    });
  });

  describe("and the phone list's calendar rows carry no occupancy", () => {
    beforeEach(() => {
      vi.stubGlobal("innerWidth", 390);
      calendar = [
        { ...soon("counted", "Counted live", -0.5), live: true },
        { ...soon("zero", "Empty live", -0.5), live: true },
        { ...soon("unknown", "Unknown live", -0.5), live: true },
        { ...soon("later", "Later show", 3) },
      ];
      live = [
        { ...soon("counted", "Counted live", -0.5), live: true, connected_addresses: ["0x1", "0x2", "0x3"] },
        { ...soon("zero", "Empty live", -0.5), live: true, connected_addresses: [] },
        { ...soon("later", "Later show", 3), live: true, connected_addresses: ["0x9"] },
      ];
    });

    // Live events also open the Live Now rail; read the phone's day list.
    const cardOf = async (name: string) =>
      (await within(await screen.findByRole("list", { name: /^Events for / })).findByRole("link", { name })).closest("article")!;

    it("should show LIVE and the live read's count on a live event", async () => {
      setup("/events?minUsers=0");
      const card = await cardOf("Counted live");
      expect(within(card).getByText("LIVE")).toBeTruthy();
      expect(within(card).getByText("3 online")).toBeTruthy();
    });

    it("should show a zero count the live read reports", async () => {
      setup("/events?minUsers=0");
      expect(within(await cardOf("Empty live")).getByText("0 online")).toBeTruthy();
    });

    it("should show LIVE without a count when neither read knows it", async () => {
      setup("/events?minUsers=0");
      const card = await cardOf("Unknown live");
      expect(within(card).getByText("LIVE")).toBeTruthy();
      expect(within(card).queryByText(/online$/)).toBeNull();
    });

    it("should show neither LIVE nor a count on a future event", async () => {
      setup("/events?minUsers=0");
      const card = await cardOf("Later show");
      expect(within(card).queryByText("LIVE")).toBeNull();
      expect(within(card).queryByText(/online$/)).toBeNull();
    });
  });

  describe("and live events are in desktop day columns", () => {
    beforeEach(() => {
      vi.stubGlobal("innerWidth", 1440);
      calendar = [
        { ...soon("parcel", "Live parcel", -0.5), live: true, x: 3, y: 7 },
        { ...soon("world", "Live world", -0.5), live: true, x: 3, y: 7, world: true, server: "gallery.dcl.eth" },
      ];
      setup("/events");
    });

    it("should link the live parcel to its coordinates", async () => {
      const jump = await screen.findByRole("link", { name: "Jump in: Live parcel" });
      expect(jump.getAttribute("href")).toMatch(/\/play\/\?position=3%2C7(&|$)/);
    });

    it("should link the live World to its named realm", async () => {
      const jump = await screen.findByRole("link", { name: "Jump in: Live world" });
      expect(jump.getAttribute("href")).toContain("realm=gallery.dcl.eth");
      expect(jump.closest("article")?.querySelector("time")?.textContent).toBe("Started 30 min. ago");
    });
  });

  it("should use one day and keep day navigation in sync inside a narrow desktop panel", async () => {
    vi.stubGlobal("innerWidth", 1440);
    let resize: (() => void) | undefined;
    vi.stubGlobal("ResizeObserver", class {
      readonly callback: () => void;
      constructor(callback: () => void) {
        this.callback = callback;
      }
      observe(element: Element) {
        if (element.id === "all-events") resize = this.callback;
      }
      disconnect() {}
    });
    const { user } = setup("/events");
    const dates = await screen.findByRole("navigation", { name: "Event days" });
    const section = dates.closest("section")!;
    Object.defineProperty(section, "clientWidth", { configurable: true, value: 430 });
    act(() => resize?.());
    expect(within(dates).getAllByRole("listitem")).toHaveLength(1);
    const date = within(dates).getByRole("listitem").textContent;
    await user.click(within(dates).getByRole("button", { name: "Navigate to next dates" }));
    expect(within(dates).getAllByRole("listitem")).toHaveLength(1);
    expect(within(dates).getByRole("listitem").textContent).toContain("Tomorrow");
    expect(within(dates).getByRole("listitem").textContent).not.toBe(date);
  });

  describe.each([
    [800, 721, 3],
    [1000, 921, 4],
    [1000, 870, 3],
  ])("when the screen is %ipx wide and the calendar %ipx", (viewport, width, columns) => {
    it(`should show ${columns} days and page ${columns} days at a time`, async () => {
      vi.stubGlobal("innerWidth", viewport);
      let resize: (() => void) | undefined;
      vi.stubGlobal("ResizeObserver", class {
        readonly callback: () => void;
        constructor(callback: () => void) {
          this.callback = callback;
        }
        observe(element: Element) {
          if (element.id === "all-events") resize = this.callback;
        }
        disconnect() {}
      });
      const { router, user } = setup("/events");
      const dates = await screen.findByRole("navigation", { name: "Event days" });
      Object.defineProperty(dates.closest("section")!, "clientWidth", { configurable: true, value: width });
      act(() => resize?.());
      expect(within(dates).getAllByRole("listitem")).toHaveLength(columns);
      expect(screen.getAllByRole("list", { name: /^Events for / })).toHaveLength(columns);
      await user.click(within(dates).getByRole("button", { name: "Navigate to next dates" }));
      expect(router.state.location.search).toBe(`?day=${columns}`);
      expect(within(dates).getAllByRole("listitem")).toHaveLength(columns);
      await user.click(within(dates).getByRole("button", { name: "Navigate to previous dates" }));
      expect(router.state.location.search).toBe("");
    });
  });

  describe("and a live event is in the phone list", () => {
    let liveCard: HTMLElement;

    beforeEach(async () => {
      vi.stubGlobal("innerWidth", 390);
      calendar = [{ ...soon("now", "Live on phone", -0.5), live: true, x: 3, y: 7 }];
      setup("/events");
      const list = await screen.findByRole("list", { name: /^Events for / });
      liveCard = within(list).getByRole("link", { name: "Live on phone" }).closest("article")!;
    });

    it("should give it JUMP IN", () => {
      expect(within(liveCard).getByRole("link", { name: "Jump in: Live on phone" }).getAttribute("href")).toMatch(
        /\/play\/\?position=3%2C7(&|$)/,
      );
    });

    it("should not offer Remind me", () => {
      expect(within(liveCard).queryByRole("button", { name: /Remind me/ })).toBeNull();
    });

    it("should offer Share", () => {
      expect(within(liveCard).getByRole("button", { name: "Share: Live on phone" })).toBeTruthy();
    });
  });

  describe("and a future event has registrations", () => {
    let card: HTMLElement;

    beforeEach(async () => {
      calendar = [soon("future", "Future registration count")];
      calendar[0]!.total_attendees = 26;
      setup("/events");
      const title = await screen.findByRole("link", {
        name: "Future registration count",
      });
      card = title.closest("article")!;
    });

    it("should not present them as current occupancy", () => {
      expect(within(card).queryByText(/online$/)).toBeNull();
    });

    it("should not mark the event as live", () => {
      expect(within(card).queryByText("LIVE")).toBeNull();
    });
  });
});

describe("columnsFor", () => {
  describe("when the desktop layout starts at a 1024px viewport", () => {
    it.each([896, 881])("should fit four columns at %ipx after page padding", (available) => {
      expect(columnsFor(1024, available)).toBe(4);
    });
  });

  // Viewport and the calendar's measured width on /events, as a browser lays the page out.
  describe.each([
    [1920, 1777, 5],
    [1536, 1393, 5],
    [1535, 1392, 4],
    [1024, 881, 4],
    [1023, 944, 4],
    [1000, 921, 4],
    [900, 821, 3],
    [800, 721, 3],
    [768, 689, 3],
    [767, 752, 1],
    [390, 358, 1],
  ])("when the screen is %ipx wide and the calendar %ipx", (viewport, available, columns) => {
    it(`should show ${columns} column(s)`, () => {
      expect(columnsFor(viewport, available)).toBe(columns);
    });
  });

  describe("when the calendar is between 768px and 1535px wide", () => {
    it("should never give a column less than 208px", () => {
      for (let viewport = 768; viewport < 1536; viewport += 1) {
        for (const inset of [0, 79, 143]) {
          const available = viewport - inset;
          const columns = columnsFor(viewport, available);
          expect(columns === 1 || (available - (columns - 1) * 16) / columns >= 208, `${viewport}/${available}`).toBe(
            true,
          );
        }
      }
    });

    it("should fit one more column wherever another 208px one fits, up to four", () => {
      for (let available = 688; available < 1536; available += 1) {
        const columns = columnsFor(1023, available);
        expect(columns === 4 || (available - columns * 16) / (columns + 1) < 208, `${available}`).toBe(true);
      }
    });
  });
});

describe("when /events opens My Events", () => {
  const SIGNER = "0x1111111111111111111111111111111111111111";
  const owned = (over: Partial<Event>) => eventRecord({ user: SIGNER, ...over }) as unknown as ManagedEvent;
  const at = (hours: number) => new Date(Date.now() + hours * HOUR).toISOString();
  let scrolled: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    scrolled = vi.fn();
    Element.prototype.scrollIntoView = scrolled as unknown as Element["scrollIntoView"];
  });

  describe("and the member is signed in", () => {
    beforeEach(() => {
      auth.identity = { signer: SIGNER } as unknown as AuthIdentity;
    });

    it("should keep the whole page and list the member's upcoming events in start order, each opening its editor with its review status", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([
          owned({ id: "later", name: "Later Party", start_at: at(48), finish_at: at(50), next_start_at: at(48), next_finish_at: at(50) }),
          owned({ id: "draft", name: "Draft Night", approved: false, start_at: at(5), finish_at: at(6), next_start_at: at(5), next_finish_at: at(6) }),
          owned({ id: "no", name: "Turned Down", approved: false, rejected: true, start_at: at(10), finish_at: at(11), next_start_at: at(10), next_finish_at: at(11) }),
          owned({ id: "over", name: "Ended Show", start_at: at(-5), finish_at: at(-4), next_start_at: at(-5), next_finish_at: at(-4) }),
          owned({ id: "gone", name: "Deleted One", deleted_by_user: true, start_at: at(3), finish_at: at(4), next_start_at: at(3), next_finish_at: at(4) }),
          owned({ id: "theirs", name: "Not Mine", user: "0x2222222222222222222222222222222222222222", start_at: at(2), finish_at: at(3), next_start_at: at(2), next_finish_at: at(3) }),
        ]);
      setup("/events?tab=my");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      await within(panel).findByRole("heading", { name: "Hosted by me" });
      const links = within(panel).getAllByRole("link").filter((link) => link.getAttribute("href")?.includes("/edit-event/"));
      expect(links.map((link) => [link.textContent, link.getAttribute("href")])).toEqual([
        ["Draft Night", "/events/edit-event/draft"],
        ["Turned Down", "/events/edit-event/no"],
        ["Later Party", "/events/edit-event/later"],
      ]);
      const items = within(panel).getAllByRole("listitem");
      expect(within(items[0]!).getByText("Pending")).toBeTruthy();
      expect(within(items[1]!).getByText("Rejected")).toBeTruthy();
      expect(within(items[2]!).getByText("Approved")).toBeTruthy();
      // Only the cover of an event still in review fades; its title and status keep their contrast.
      expect(items[0]!.querySelector("[data-dimmed]")?.contains(within(items[0]!).getByRole("link", { name: "Draft Night" }))).toBe(false);
      expect(items[0]!.querySelector("[data-dimmed]")).toBeTruthy();
      expect(items[2]!.querySelector("[data-dimmed]")).toBeNull();
      expect(screen.getByRole("tab", { name: "My Events" }).getAttribute("aria-selected")).toBe("true");
      expect(screen.queryByRole("navigation", { name: "Event days" })).toBeNull();
      expect(screen.getByRole("heading", { name: "Upcoming" })).toBeTruthy();
      expect(vi.mocked(loadAllOwnedEvents)).toHaveBeenCalledWith(auth.identity, expect.anything());
      await waitFor(() => expect(scrolled).toHaveBeenCalledOnce());
      expect(scrolled.mock.contexts[0]).toBe(document.getElementById("all-events"));
    });

    it("should show an uploaded cover the page's own http origin serves", async () => {
      const poster = "/events-assets-099ac00/poster/abc.png";
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([
          owned({ id: "covered", name: "Covered", image: `http://127.0.0.1:5254${poster}`, start_at: at(5), finish_at: at(6), next_start_at: at(5), next_finish_at: at(6) }),
        ]);
      setup("/events?tab=my", DESKTOP, "http://127.0.0.1:5254");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      const card = (await within(panel).findByRole("link", { name: "Covered" })).closest("li")!;
      expect(card.querySelector("img")?.getAttribute("src")).toBe(poster);
    });

    it("should count a recurring event by its next occurrence", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([
          owned({ id: "weekly", name: "Weekly", recurrent: true, start_at: at(-200), finish_at: at(-199), next_start_at: at(30), next_finish_at: at(31) }),
        ]);
      setup("/events?tab=my");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      expect((await within(panel).findByRole("link", { name: "Weekly" })).getAttribute("href")).toBe("/events/edit-event/weekly");
    });

    it("should show the empty card with Create event when the member has no upcoming events", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([owned({ id: "over", start_at: at(-5), finish_at: at(-4), next_start_at: at(-5), next_finish_at: at(-4) })]);
      setup("/events?tab=my");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      expect(await within(panel).findByText("You don't have any event created")).toBeTruthy();
      expect(within(panel).getByRole("link", { name: "Create event" }).getAttribute("href")).toBe("/events/new-event");
      await waitFor(() => expect(scrolled).toHaveBeenCalledOnce());
    });

    it("should report a failed read with a Retry that reads again, and no empty card", async () => {
      vi.mocked(loadAllOwnedEvents).mockRejectedValueOnce(new CatalystError("down", "/events/api/events", 503));
      vi.mocked(loadAllOwnedEvents).mockResolvedValueOnce([]);
      const { user } = setup("/events?tab=my");
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toContain("Couldn't load your events.");
      expect(screen.queryByText("You don't have any event created")).toBeNull();
      await user.click(within(alert).getByRole("button", { name: "Retry" }));
      expect(await screen.findByText("You don't have any event created")).toBeTruthy();
      expect(vi.mocked(loadAllOwnedEvents)).toHaveBeenCalledTimes(2);
    });

    it("should keep the listed events when a later read fails", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValueOnce([
        owned({ id: "kept", name: "Kept Party", start_at: at(5), finish_at: at(6), next_start_at: at(5), next_finish_at: at(6) }),
      ]);
      vi.mocked(loadAllOwnedEvents).mockRejectedValueOnce(new CatalystError("down", "/events/api/events", 503));
      const { client } = setup("/events?tab=my");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      await within(panel).findByRole("link", { name: "Kept Party" });

      // The observer reports on a later task, so the failed read is rendered before the page is read.
      await act(async () => {
        await client.refetchQueries();
        await new Promise((resolve) => setTimeout(resolve, 0));
      });
      expect(client.getQueryState(["private", SIGNER, "events", "mine"])?.status).toBe("error");

      expect(vi.mocked(loadAllOwnedEvents)).toHaveBeenCalledTimes(2);
      expect(within(panel).getByRole("link", { name: "Kept Party" })).toBeTruthy();
      expect(screen.queryByText("Couldn't load your events.")).toBeNull();
    });

    it("should go back to All Events from its tab without leaving the page", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([]);
      const { router, user } = setup("/events?tab=my");
      await screen.findByText("You don't have any event created");
      await user.click(screen.getByRole("tab", { name: "All Events" }));
      expect(router.state.location.search).toBe("");
      expect(await screen.findByRole("tabpanel", { name: "All Events" })).toBeTruthy();
    });

    it("should fall back to All Events, without sending to sign in, when the member signs out on it", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([]);
      const { router } = setup("/events?tab=my");
      await screen.findByText("You don't have any event created");
      auth.identity = null;
      await act(() => router.navigate("/events?tab=my&day=1"));
      await waitFor(() => expect(router.state.location.search).toBe("?day=1"));
      expect(await screen.findByRole("heading", { name: "All Events" })).toBeTruthy();
      expect(signIn.openSignIn).not.toHaveBeenCalled();
    });

    it("should ask to sign in when a later link opens My Events after the sign-out", async () => {
      vi.mocked(loadAllOwnedEvents).mockResolvedValue([]);
      signIn.openSignIn.mockImplementation(() => {});
      const { router } = setup("/events?tab=my");
      await screen.findByText("You don't have any event created");
      auth.identity = null;
      await act(() => router.navigate("/events?tab=my&day=1"));
      await waitFor(() => expect(router.state.location.search).toBe("?day=1"));
      await act(() => router.navigate("/events?tab=my"));
      await waitFor(() => expect(signIn.openSignIn).toHaveBeenCalledWith({ redirectTo: "/events?tab=my" }));
      expect(router.state.location.search).toBe("?tab=my");
    });
  });

  it("should send a signed-out visitor to sign in and back to My Events, reading nothing", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { origin: "https://example.org", pathname: "/events", search: "?tab=my", hash: "", assign });
    setup("/events?tab=my");
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/auth/login?redirectTo=%2Fevents%3Ftab%3Dmy"));
    expect(assign).toHaveBeenCalledOnce();
    expect(vi.mocked(loadAllOwnedEvents)).not.toHaveBeenCalled();
    expect(screen.queryByRole("tabpanel", { name: "My Events" })).toBeNull();
  });
});

describe("when /events pages without a date range", () => {
  it("should page as it did: a full row of days, and Next until the year's last offset", async () => {
    const { router, user } = setup("/events?day=362");
    const labels = await within(await screen.findByRole("navigation", { name: "Event days" })).findAllByRole("listitem");
    expect(labels).toHaveLength(4);
    const next = screen.getByRole("button", { name: "Navigate to next dates" }) as HTMLButtonElement;
    expect(next.disabled).toBe(false);
    await user.click(next);
    expect(router.state.location.search).toBe("?day=365");
    expect((screen.getByRole("button", { name: "Navigate to next dates" }) as HTMLButtonElement).disabled).toBe(true);
    expect(within(screen.getByRole("navigation", { name: "Event days" })).getAllByRole("listitem")).toHaveLength(4);
  });
});

describe("when /events is linked with a date range", () => {
  /** An event on the local calendar day `day` days after NOW, at 15:00. */
  const onDay = (id: string, day: number) => {
    const start = new Date(2026, 10, 19 + day, 15);
    const finish = new Date(2026, 10, 19 + day, 16);
    return eventRecord({ id, name: id, start_at: start.toISOString(), next_start_at: start.toISOString(), finish_at: finish.toISOString(), next_finish_at: finish.toISOString() });
  };
  const dayLabels = async () =>
    within(await screen.findByRole("navigation", { name: "Event days" })).getAllByRole("listitem").map((item) => item.textContent);
  const calendarReads = () => vi.mocked(fetchEvents).mock.calls.map(([params]) => params).filter((params) => params?.list === "active");
  const button = (name: string) => screen.getByRole("button", { name }) as HTMLButtonElement;

  beforeEach(() => {
    calendar = [onDay("day1", 1), onDay("day2", 2), onDay("day3", 3), onDay("day6", 6)];
  });

  it("should keep the page's header as it was: the hidden title and the create link", async () => {
    setup("/events?from=2026-11-21&to=2026-11-22");
    await dayLabels();
    expect(screen.getAllByRole("heading", { level: 1 }).map((heading) => heading.textContent)).toEqual(["Events"]);
    expect(screen.getByRole("link", { name: "Create an Event" }).getAttribute("href")).toBe("/events/new-event");
  });

  it("should show only the range's days, bounded both ways, and read the calendar up to it", async () => {
    setup("/events?from=2026-11-21&to=2026-11-22");
    expect(await dayLabels()).toHaveLength(2);
    expect(button("Navigate to previous dates").disabled).toBe(true);
    expect(button("Navigate to next dates").disabled).toBe(true);
    expect(await screen.findByRole("link", { name: "day2" })).toBeTruthy();
    expect(screen.getByRole("link", { name: "day3" })).toBeTruthy();
    expect(screen.queryByRole("link", { name: "day1" })).toBeNull();
    expect(screen.queryByRole("link", { name: "day6" })).toBeNull();
    expect(calendarReads()).toContainEqual(expect.objectContaining({ list: "active", to: "2026-11-24T00:00:00.000Z", offset: 0 }));
  });

  it("should page inside the range and stop at its last day", async () => {
    const { router, user } = setup("/events?from=2026-11-20&to=2026-11-25");
    expect(await dayLabels()).toHaveLength(4);
    await user.click(button("Navigate to next dates"));
    expect(router.state.location.search).toBe("?from=2026-11-20&to=2026-11-25&day=5");
    expect(await dayLabels()).toHaveLength(2);
    expect(button("Navigate to next dates").disabled).toBe(true);
    await user.click(button("Navigate to previous dates"));
    expect(router.state.location.search).toBe("?from=2026-11-20&to=2026-11-25&day=1");
    expect(button("Navigate to previous dates").disabled).toBe(true);
  });

  it("should say so when no event falls in it", async () => {
    setup("/events?from=2026-11-24&to=2026-11-24");
    expect(await screen.findByText("No events this day.")).toBeTruthy();
    expect(await dayLabels()).toHaveLength(1);
  });

  it("should keep the open detail and clamp a pager position past the range to its last day", async () => {
    setup("/events?from=2026-11-21&to=2026-11-22&day=40&id=day2");
    expect(await screen.findByRole("dialog")).toBeTruthy();
    const labels = await dayLabels();
    expect(labels).toHaveLength(1);
    expect(labels[0]).toMatch(/November 22, 2026$/);
    expect(button("Navigate to previous dates").disabled).toBe(false);
    expect(button("Navigate to next dates").disabled).toBe(true);
  });

  it("should still bound the read when the range ends today", async () => {
    setup("/events?from=2026-11-19&to=2026-11-19");
    expect(await dayLabels()).toHaveLength(1);
    await waitFor(() => expect(calendarReads().length).toBeGreaterThan(0));
    expect(calendarReads()).toContainEqual(expect.objectContaining({ to: "2026-11-21T00:00:00.000Z" }));
  });

  describe("and the range is invalid", () => {
    it.each([
      ["a start after the end", "from=2026-11-25&to=2026-11-21&day=2"],
      ["an impossible date", "from=2026-11-31&to=2026-12-02&day=2"],
      ["a range already over", "from=2026-11-01&to=2026-11-02&day=2"],
      ["a range that ended yesterday", "from=2026-11-18&to=2026-11-18&day=2"],
    ])("should ignore %s and keep the plain pager", async (_name, query) => {
      setup(`/events?${query}`);
      expect(await dayLabels()).toHaveLength(4);
      expect(button("Navigate to previous dates").disabled).toBe(false);
      await waitFor(() => expect(calendarReads().length).toBeGreaterThan(0));
      expect(calendarReads().every((params) => params?.to === undefined)).toBe(true);
    });
  });

  describe("and a member opens My Events", () => {
    const SIGNER = "0x1111111111111111111111111111111111111111";

    beforeEach(() => {
      auth.identity = { signer: SIGNER } as unknown as AuthIdentity;
      Element.prototype.scrollIntoView = vi.fn() as unknown as Element["scrollIntoView"];
      vi.mocked(loadAllOwnedEvents).mockResolvedValue(
        [onDay("mine1", 1), onDay("mine3", 3)].map((event) => ({ ...event, user: SIGNER }) as unknown as ManagedEvent),
      );
    });

    it("should list every one of the member's events, offer no date control and keep the views as they were", async () => {
      setup("/events?tab=my&from=2026-11-22&to=2026-11-23");
      const panel = await screen.findByRole("tabpanel", { name: "My Events" });
      expect(await within(panel).findByRole("link", { name: "mine3" })).toBeTruthy();
      expect(within(panel).getByRole("link", { name: "mine1" })).toBeTruthy();
      expect(screen.queryByRole("button", { name: /^Starting day/ })).toBeNull();
      expect(screen.getByRole("tab", { name: "My Events" }).getAttribute("href")).toBe("/events?tab=my");
      expect(screen.getByRole("tab", { name: "All Events" }).getAttribute("href")).toBe("/events");
    });
  });
});

describe("when the All Events date control is used", () => {
  const trigger = () => screen.findByRole("button", { name: /^Starting day/ });
  const days = async () => within(await screen.findByRole("navigation", { name: "Event days" })).getAllByRole("listitem");

  it("should open one month at the visible day and cancel without changing the link", async () => {
    const { router, user } = setup("/events?day=4");
    const button = await trigger();
    await user.click(button);
    expect(screen.getAllByRole("grid")).toHaveLength(1);
    expect(document.activeElement?.getAttribute("data-date")).toBe("2026-11-23");
    expect(screen.queryByRole("button", { name: /Any date|Next 7 days|Custom|Apply/ })).toBeNull();
    await user.keyboard("{Escape}");
    expect(button.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(button);
    expect(router.state.location.search).toBe("?day=4");
  });

  it("should immediately show consecutive days across a year boundary after selecting one day", async () => {
    const { router, user } = setup("/events?date=2026-12-30");
    await user.click(await trigger());
    await user.keyboard("{ArrowRight}{Enter}");
    expect(router.state.location.search).toBe("?date=2026-12-31");
    expect(document.activeElement).toBe(await trigger());
    expect((await trigger()).getAttribute("aria-label") ?? (await trigger()).textContent).toMatch(/Dec 31, 2026/);
    const labels = (await days()).map(day => day.textContent);
    expect(labels).toHaveLength(4);
    expect(labels[0]).toMatch(/December 31, 2026$/);
    expect(labels[3]).toMatch(/January 3, 2027$/);
    await user.click(screen.getByRole("button", { name: "Navigate to next dates" }));
    expect(router.state.location.search).toBe("?date=2027-01-04");
    await user.click(screen.getByRole("button", { name: "Navigate to previous dates" }));
    expect(router.state.location.search).toBe("?date=2026-12-31");
  });

  it("should move one month at a time and select the first clicked day", async () => {
    const { router, user } = setup("/events");
    await user.click(await trigger());
    expect((screen.getByRole("button", { name: "Wednesday, November 18, 2026" }) as HTMLButtonElement).disabled).toBe(true);
    await user.click(screen.getByRole("button", { name: "Next month" }));
    expect(screen.getAllByRole("grid").map(grid => grid.getAttribute("aria-labelledby"))).toHaveLength(1);
    expect(screen.getByRole("grid", { name: "December 2026" })).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Previous month" }));
    await user.click(screen.getByRole("button", { name: "Saturday, November 21, 2026" }));
    expect(router.state.location.search).toBe("?date=2026-11-21");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("should return to today from a legacy range and keep unrelated parameters", async () => {
    const { router, user } = setup("/events?from=2026-11-21&to=2026-11-22&day=1&minUsers=3");
    await user.click(await trigger());
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Today" }));
    expect(router.state.location.search).toBe("?minUsers=3");
    expect((await days())[0].textContent).toMatch(/November 19, 2026$/);
  });
});
