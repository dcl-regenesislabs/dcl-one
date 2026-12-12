// @vitest-environment jsdom
import { focusManager, type InfiniteData, QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ComponentProps, ReactNode } from "react";
import { createRoutesStub, useLocation, useNavigate, Outlet, RouterContextProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { loadPlaceRating, loadPlaceViewer, savePlaceFavorite, savePlaceLike } from "@/data/lib/catalyst/places/interactions";
import { destination } from "@/data/lib/catalyst/places/destination.fixture";
import { placesKeys } from "@/data/lib/catalyst/places/discover";
import { fetchDestinations, type DestinationPage, type Destination, type DestinationParams } from "@/data/lib/catalyst/places/destinations";
import { pageSid } from "@/core/lib/telemetry/session";
import { usePrivateQueryLifecycle } from "@/features/components/chrome/usePrivateQueryLifecycle";
import { openSignIn } from "@/features/components/auth/signin-store";

import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";

import WorldDetailRoute from "./places_.world.$name";
import Places, { clientLoader, resetPlacesFlagsRead } from "./places";
import { page, track } from "@/core/lib/telemetry/track";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);
const auth = vi.hoisted(() => ({ current: { isConnected: false, identity: null as null | { signer: string } } }));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => auth.current }));
vi.mock("@/data/lib/catalyst/places/interactions", () => ({ loadPlaceRating: vi.fn(), loadPlaceViewer: vi.fn(), savePlaceFavorite: vi.fn(), savePlaceLike: vi.fn() }));
vi.mock("@/features/components/auth/signin-store", () => ({ openSignIn: vi.fn() }));
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn(), page: vi.fn() }));
vi.mock("@/features/components/chrome/SitesLayout", () => ({ default: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("@/data/lib/catalyst/places/destinations", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/places/destinations")>()),
  fetchDestinations: vi.fn(),
}));

const DESKTOP = { kind: "desktop", os: "macos", arch: "unknown" } as const;
const MEMBER = "0x00000000000000000000000000000000000000cc";

type Feeds = { browse?: Destination[] | Error; live?: Destination[] | Promise<Destination[]>; member?: Destination[] | Error; total?: number };

function serve(feeds: Feeds) {
  vi.mocked(fetchDestinations).mockImplementation(async (params: DestinationParams = {}) => {
    const pick = params.only_favorites || params.owner ? feeds.member : params.limit === 40 ? feeds.live : feeds.browse;
    if (pick instanceof Error) throw pick;
    const data = await (pick ?? []);
    return { data, total: feeds.total ?? data.length, received: data.length, copy: null };
  });
}

function Location() {
  const location = useLocation();
  return <output aria-label="Location">{location.pathname + location.search}</output>;
}

function SessionFrame() {
  useLocation();
  usePrivateQueryLifecycle(auth.current.isConnected ? (auth.current.identity?.signer ?? null) : null);
  return <Outlet />;
}

const studio = destination({ id: "not-the-world-name", title: "Studio", contact_name: "Artist", world: true, world_name: "studio.dcl.eth" });

function DestinationPage() {
  const navigate = useNavigate();
  return <><p>Place page</p><Location /><button onClick={() => navigate(-1)}>Back to Places</button></>;
}

function renderPage(url = "/places", platform: object = DESKTOP, unavailable = false, loaderSid: string | null = "sid", liveMinUsers?: number) {
  const Stub = createRoutesStub([
    {
      id: "root",
      path: "/",
      Component: SessionFrame,
      loader: () => ({
        sid: pageSid(new Request("https://example.org/places", { headers: { cookie: "sid=root-session" } }), new RouterContextProvider()),
      }),
      children: [
        {
          path: "places",
          Component: (props: ComponentProps<typeof Places>) => (
            <>
              <Places {...props} />
              <Location />
            </>
          ),
          loader: () => ({ sid: loaderSid ?? undefined, platform, dehydratedState: undefined, unavailable, liveMinUsers }),
        },
      ],
    },
    { path: "/places/:id", Component: DestinationPage },
    {
      path: "/places/world/:name",
      Component: (props: ComponentProps<typeof WorldDetailRoute>) => (
        <>
          <WorldDetailRoute {...props} />
          <Location />
        </>
      ),
      loader: () => ({
        place: studio, scenes: [], sid: "sid", livePlayers: 0, mobile: true, unavailable: false,
        travel: { playBase: "/play/", jumpHref: "/play/?realm=studio.dcl.eth" },
      }),
    },
  ]);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <Stub initialEntries={[url]} />
    </QueryClientProvider>,
  );
  return { user: userEvent.setup(), client };
}

const location = () => screen.getByRole("status", { name: "Location" }).textContent ?? "";

beforeEach(() => {
  resetPlacesFlagsRead();
  auth.current = { isConnected: false, identity: null };
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => Response.json([])),
  );
  Element.prototype.scrollIntoView = vi.fn();
});

afterEach(() => {
  cleanup();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

const pageOf = (prefix: string) => Array.from({ length: 48 }, (_, i) => destination({ id: `${prefix}${i}`, title: `Place ${i}` }));
const owner = (n: number) => `0x${n.toString(16).padStart(40, "0")}`;
const LOAD_ERROR = "Something went wrong loading places.";


/** Opens the category Dropdown and presses the named option. */
async function pickCategory(user: ReturnType<typeof userEvent.setup>, select: HTMLElement, name: string) {
  await user.click(select);
  await user.click(await screen.findByRole("option", { name }));
}

describe("Places page", () => {
  let user: ReturnType<typeof userEvent.setup>;
  let client: QueryClient;

  beforeEach(() => {
    auth.current = { isConnected: false, identity: null };
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => Response.json([])),
    );
    Element.prototype.scrollIntoView = vi.fn();
  });

  afterEach(() => {
    cleanup();
    vi.resetAllMocks();
    vi.unstubAllGlobals();
  });

  describe("place card actions", () => {
    function deferred<T>() {
      let resolve!: (value: T) => void;
      const promise = new Promise<T>((done) => { resolve = done; });
      return { promise, resolve };
    }

    const action = (name: string) => screen.getByRole("button", { name: name + " Gallery" });

    async function openGrid(signedIn: boolean) {
      if (signedIn) auth.current = { isConnected: true, identity: { signer: MEMBER } };
      serve({ browse: [destination({ id: "gallery", title: "Gallery", like_rate: 0.91 })] });
      const { client } = renderPage();
      await screen.findByRole("link", { name: "Gallery" });
      return client;
    }

    it("leaves existing likes and favourites intact when tapped before the signed viewer is known", async () => {
      const read = deferred<{ liked: boolean; favorite: boolean }>();
      vi.mocked(loadPlaceViewer).mockReturnValue(read.promise);
      auth.current = { isConnected: true, identity: { signer: MEMBER } };
      serve({ member: [destination({ id: "gallery", title: "Gallery" })] });
      renderPage("/places?tab=favourites");
      const link = await screen.findByRole("link", { name: "Gallery" });
      fireEvent.pointerEnter(link);
      await waitFor(() => expect(loadPlaceViewer).toHaveBeenCalledTimes(1));
      const like = action("Like");
      const favorite = action("Favorite");
      expect(like.getAttribute("aria-pressed")).toBeNull();
      expect(favorite.getAttribute("aria-pressed")).toBe("true");
      expect(like.getAttribute("aria-disabled")).toBe("true");
      expect(like.getAttribute("aria-busy")).toBeNull();
      expect(favorite.getAttribute("aria-busy")).toBeNull();
      fireEvent.click(like);
      fireEvent.click(favorite);
      expect(like.getAttribute("aria-busy")).toBe("true");
      expect(favorite.getAttribute("aria-busy")).toBeNull();
      expect(screen.getByText("Loading your saved place actions. Try again in a moment.")).toBeTruthy();
      expect(loadPlaceViewer).toHaveBeenCalledTimes(1);
      await act(() => read.resolve({ liked: true, favorite: true }));
      await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("true"));
      expect(like.getAttribute("aria-busy")).toBeNull();
      expect(savePlaceLike).not.toHaveBeenCalled();
      expect(savePlaceFavorite).not.toHaveBeenCalled();
    });

    it("seeds only the saved grid when Live Now is visible on Favourites", async () => {
      auth.current = { isConnected: true, identity: { signer: MEMBER } };
      serve({
        member: [destination({ id: "saved", title: "Saved place" })],
        live: [destination({ id: "busy", title: "Busy place", user_count: 5 })],
      });
      renderPage("/places?tab=favourites");
      const saved = await screen.findByRole("button", { name: "Favorite Saved place" });
      const live = await screen.findByRole("button", { name: "Favorite Busy place" });
      expect(saved.getAttribute("aria-pressed")).toBe("true");
      expect(live.getAttribute("aria-pressed")).toBeNull();
      expect(loadPlaceViewer).not.toHaveBeenCalled();
    });

    it.each([false, true])("loads viewport-visible actions only on touch (hover none: %s)", async (touch) => {
      let observer: IntersectionObserverCallback | undefined;
      vi.stubGlobal("matchMedia", (query: string) => ({ matches: touch && query === "(hover: none)", addEventListener() {}, removeEventListener() {} }));
      vi.stubGlobal("IntersectionObserver", class {
        constructor(private notify: IntersectionObserverCallback) {}
        observe(target: Element) { if (target.tagName === "LI") observer = this.notify; }
        disconnect() {}
        unobserve() {}
      });
      vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: false, favorite: true });
      await openGrid(true);
      if (observer) act(() => observer!([{ isIntersecting: true } as IntersectionObserverEntry], {} as IntersectionObserver));
      if (!touch) {
        expect(loadPlaceViewer).not.toHaveBeenCalled();
        fireEvent.pointerEnter(action("Favorite"));
      }
      await waitFor(() => expect(action("Favorite").getAttribute("aria-pressed")).toBe("true"));
      expect(loadPlaceViewer).toHaveBeenCalledTimes(1);
    });

    it("keeps focus during a vote, ignores repeat presses, and refreshes the displayed approval", async () => {
      const write = deferred<void>();
      vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: null, favorite: false });
      vi.mocked(savePlaceLike).mockReturnValue(write.promise);
      const client = await openGrid(true);
      const key = placesKeys.browse({ category: "all", search: "" });
      const secondPage = { data: [destination({ id: "neighbor", title: "Neighbor" })], total: 2, copy: null };
      act(() => client.setQueryData<InfiniteData<DestinationPage>>(key, (feed) =>
        feed && { ...feed, pages: [...feed.pages, secondPage], pageParams: [0, 48] }));

      const like = action("Like");
      act(() => like.focus());
      await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("false"));
      fireEvent.click(like);
      await waitFor(() => expect(like.getAttribute("aria-disabled")).toBe("true"));
      expect(document.activeElement).toBe(like);
      fireEvent.click(like);
      expect(savePlaceLike).toHaveBeenCalledTimes(1);
      vi.mocked(fetchDestinations).mockClear();
      await client.invalidateQueries({ queryKey: key, refetchType: "none" });
      vi.mocked(loadPlaceRating).mockResolvedValue(0.92);
      await act(() => write.resolve());
      expect(await screen.findByText("92%")).toBeTruthy();
      const feed = client.getQueryData<InfiniteData<DestinationPage>>(key);
      expect(feed?.pageParams).toEqual([0, 48]);
      expect(client.getQueryState(key)?.isInvalidated).toBe(true);
      expect(feed?.pages.map((page) => page.data.map((row) => row.id))).toEqual([["gallery"], ["neighbor"]]);
      expect(fetchDestinations).not.toHaveBeenCalled();
      expect(loadPlaceRating).toHaveBeenCalledTimes(1);
      expect(document.activeElement).toBe(like);
    });

    describe("when a second vote supersedes the first rating read", () => {
      beforeEach(() => {
        vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: null, favorite: false });
        vi.mocked(savePlaceLike).mockResolvedValue({});
        vi.mocked(loadPlaceRating)
          .mockImplementationOnce(() => new Promise(() => {}))
          .mockResolvedValueOnce(0.87);
      });

      it("should keep the browse feed cached after window focus", async () => {
        const client = await openGrid(true);
        const key = placesKeys.browse({ category: "all", search: "" });
        const like = action("Like");
        fireEvent.focus(like);
        await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("false"));
        fireEvent.click(like);
        await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("true"));
        expect(loadPlaceRating).toHaveBeenCalledTimes(1);
        fireEvent.click(action("Dislike"));
        expect(await screen.findByText("87%")).toBeTruthy();
        expect(client.getQueryState(key)?.isInvalidated).toBe(false);
        vi.mocked(fetchDestinations).mockClear();
        await act(async () => {
          focusManager.setFocused(false);
          focusManager.setFocused(true);
          await new Promise((resolve) => setTimeout(resolve, 0));
          focusManager.setFocused(undefined);
        });
        expect(fetchDestinations).not.toHaveBeenCalled();
      });
    });

    it("preserves a successful vote and the last known rating when the public rating cannot load", async () => {
      vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: null, favorite: false });
      vi.mocked(savePlaceLike).mockResolvedValue({});
      vi.mocked(loadPlaceRating).mockRejectedValue(new Error("offline"));
      await openGrid(true);
      const like = action("Like");
      fireEvent.focus(like);
      await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("false"));
      vi.mocked(fetchDestinations).mockClear();
      fireEvent.click(like);
      await waitFor(() => expect(like.getAttribute("aria-pressed")).toBe("true"));
      expect(screen.getByText("91%")).toBeTruthy();
      expect(fetchDestinations).not.toHaveBeenCalled();
      expect(loadPlaceRating).toHaveBeenCalledTimes(1);
    });

    it("asks a guest to sign in and leaves their vote and save untouched", async () => {
      await openGrid(false);
      for (const name of ["Like", "Dislike", "Favorite"]) fireEvent.click(action(name));
      expect(openSignIn).toHaveBeenCalledTimes(3);
      expect(loadPlaceViewer).not.toHaveBeenCalled();
      expect(savePlaceLike).not.toHaveBeenCalled();
      expect(savePlaceFavorite).not.toHaveBeenCalled();
      expect(screen.getByText("91%")).toBeTruthy();
    });

    it("reads the signed vote on focus and clears an existing dislike", async () => {
      vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: false, favorite: true });
      await openGrid(true);
      expect(loadPlaceViewer).not.toHaveBeenCalled();
      const dislike = action("Dislike");
      fireEvent.focus(dislike);
      await waitFor(() => expect(dislike.getAttribute("aria-pressed")).toBe("true"));
      fireEvent.click(dislike);
      await waitFor(() => expect(savePlaceLike).toHaveBeenCalledWith({ signer: MEMBER }, "gallery", null));
      await waitFor(() => expect(dislike.getAttribute("aria-pressed")).toBe("false"));
      const favorite = action("Favorite");
      fireEvent.click(favorite);
      await waitFor(() => expect(savePlaceFavorite).toHaveBeenCalledWith({ signer: MEMBER }, "gallery", false));
    });

    it("keeps the previous favorite and reports a failed save", async () => {
      vi.mocked(loadPlaceViewer).mockResolvedValue({ liked: null, favorite: false });
      vi.mocked(savePlaceFavorite).mockRejectedValue(new Error("offline"));
      await openGrid(true);
      const favorite = action("Favorite");
      fireEvent.focus(favorite);
      await waitFor(() => expect(favorite.getAttribute("aria-pressed")).toBe("false"));
      fireEvent.click(favorite);
      await waitFor(() => expect(screen.getByRole("alert", { name: "Place action error" }).textContent).toContain("Could not update"));
      expect(favorite.getAttribute("aria-pressed")).toBe("false");
    });

    it("keeps an unread vote unchanged when the viewer cannot be loaded", async () => {
      vi.mocked(loadPlaceViewer).mockRejectedValue(new Error("unavailable"));
      await openGrid(true);
      fireEvent.click(action("Like"));
      await waitFor(() => expect(screen.getByRole("alert", { name: "Place action error" }).textContent).toContain("Could not load"));
      expect(savePlaceLike).not.toHaveBeenCalled();
    });

    const withClipboard = async (writeText: ReturnType<typeof vi.fn>, run: () => Promise<void>) => {
      const clipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
      try {
        await run();
      } finally {
        if (clipboard) Object.defineProperty(navigator, "clipboard", clipboard);
        else Reflect.deleteProperty(navigator, "clipboard");
      }
    };
    const chooseShare = (entry: string) => {
      fireEvent.click(action("Share"));
      fireEvent.click(screen.getByRole("menuitem", { name: entry }));
    };

    it("opens the Share menu without copying or signing in", async () => {
      const writeText = vi.fn().mockResolvedValue(undefined);
      await openGrid(false);
      await withClipboard(writeText, async () => {
        fireEvent.click(action("Share"));
        expect(action("Share").getAttribute("aria-haspopup")).toBe("menu");
        expect(action("Share").getAttribute("aria-expanded")).toBe("true");
        expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Share on X", "Copy link"]);
        expect(writeText).not.toHaveBeenCalled();
        expect(openSignIn).not.toHaveBeenCalled();
      });
    });

    it("copies the detail URL from Copy link, every time", async () => {
      const writeText = vi.fn().mockResolvedValue(undefined);
      await openGrid(false);
      await withClipboard(writeText, async () => {
        chooseShare("Copy link");
        expect(screen.queryByRole("menu")).toBeNull();
        const region = screen.getByRole("status", { name: "Place action confirmation" });
        const first = await within(region).findByText("Place link copied.");
        chooseShare("Copy link");
        await waitFor(() => expect(within(region).getByText("Place link copied.")).not.toBe(first));
        expect(writeText).toHaveBeenCalledTimes(2);
        expect(writeText).toHaveBeenCalledWith(new URL("/places/gallery", window.location.origin).href);
      });
    });

    it("reports a refused copy", async () => {
      await openGrid(false);
      await withClipboard(vi.fn().mockRejectedValue(new Error("denied")), async () => {
        chooseShare("Copy link");
        await waitFor(() => expect(screen.getByRole("alert", { name: "Place action error" }).textContent).toContain("Could not copy the place link."));
      });
    });

    it("posts the detail link on X in a new tab", async () => {
      const open = vi.spyOn(window, "open").mockReturnValue(null);
      const writeText = vi.fn();
      await openGrid(false);
      await withClipboard(writeText, async () => {
        chooseShare("Share on X");
        const url = new URL("/places/gallery", window.location.origin).href;
        expect(open).toHaveBeenCalledWith(`https://x.com/intent/post?text=Gallery&url=${encodeURIComponent(url)}`, "_blank", "noopener");
        expect(writeText).not.toHaveBeenCalled();
        expect(screen.queryByRole("menu")).toBeNull();
      });
    });

    it("opens the Share menu from the keyboard on its first entry and gives the focus back on Escape, without sharing", async () => {
      const user = userEvent.setup();
      const writeText = vi.fn();
      await openGrid(false);
      await withClipboard(writeText, async () => {
        action("Share").focus();
        await user.keyboard("{Enter}");
        expect(document.activeElement).toBe(screen.getByRole("menuitem", { name: "Share on X" }));
        await user.keyboard("{Escape}");
        expect(screen.queryByRole("menu")).toBeNull();
        expect(action("Share").getAttribute("aria-expanded")).toBe("false");
        expect(document.activeElement).toBe(action("Share"));
        expect(writeText).not.toHaveBeenCalled();
      });
    });

    it("closes the Share menu on a press outside it, without sharing", async () => {
      const writeText = vi.fn();
      await openGrid(false);
      await withClipboard(writeText, async () => {
        fireEvent.click(action("Share"));
        fireEvent.mouseDown(document.body);
        expect(screen.queryByRole("menu")).toBeNull();
        expect(writeText).not.toHaveBeenCalled();
      });
    });
  });

  describe("while the initial Live Now read is pending", () => {
    let resolveLive: (rows: Destination[]) => void;
    let rejectLive: (reason: Error) => void;

    beforeEach(() => {
      serve({ live: new Promise<Destination[]>((resolve, reject) => {
        resolveLive = resolve;
        rejectLive = reject;
      }) });
      renderPage();
    });

    it("replaces the four noninteractive skeletons with the matching live cards", async () => {
      const section = await screen.findByRole("region", { name: "Live Now", busy: true });
      expect(section.querySelectorAll('[role="progressbar"]')).toHaveLength(4);
      expect(within(section).queryByRole("button")).toBeNull();
      await act(async () => resolveLive([destination({ id: "live", title: "Live place", user_count: 8 })]));
      expect(await within(section).findByRole("link", { name: "Live place" })).toBeTruthy();
      expect(section.querySelector('[role="progressbar"]')).toBeNull();
    });

    it.each(["empty", "failed"])("hides Live Now after a %s response", async (outcome) => {
      await screen.findByRole("region", { name: "Live Now", busy: true });
      await act(async () => {
        if (outcome === "empty") resolveLive([]);
        else rejectLive(new Error("Live places unavailable"));
      });
      await waitFor(() => expect(screen.queryByRole("region", { name: "Live Now" })).toBeNull());
    });
  });

  describe("when the Explore grid loads", () => {
    describe("and Live Now shows one of the feed's places", () => {
      let grid: HTMLElement;

      beforeEach(async () => {
        const busy = destination({ id: "busy", title: "Busy", user_count: 5 });
        serve({ browse: [busy, destination({ id: "quiet", title: "Quiet" })], live: [busy] });
        renderPage();
        await screen.findByRole("link", { name: "Quiet" });
        grid = screen.getByRole("list", { name: "Explore all" });
      });

      it("should list the feed", () => {
        expect(within(grid).getByRole("link", { name: "Quiet" })).toBeTruthy();
      });

      it("should leave out what Live Now already shows", () => {
        expect(within(grid).queryByRole("link", { name: "Busy" })).toBeNull();
      });

      it("should show Live Now", () => {
        expect(screen.getByRole("heading", { name: "Live Now" })).toBeTruthy();
      });
    });

    describe("and the page loader hands no session", () => {
      beforeEach(async () => {
        serve({ browse: [destination({ title: "Quiet" })] });
        ({ user } = renderPage("/places", DESKTOP, false, null));
        await user.click(await screen.findByRole("link", { name: "Quiet" }));
      });

      it("should retain the existing root session for list analytics", () => {
        expect(track).toHaveBeenCalledWith("place_list_viewed", expect.anything(), { sid: "root-session", story: "misc/browse-places" });
      });

      it("should retain the existing root session for click analytics", () => {
        expect(track).toHaveBeenCalledWith("place_card_clicked", expect.anything(), { sid: "root-session", story: "misc/browse-places" });
      });

      it("should send the legacy Places page view once with the root session", () => {
        expect(page).toHaveBeenCalledTimes(1);
        expect(page).toHaveBeenCalledWith("Places — Decentraland", {}, { sid: "root-session" });
      });
    });

    describe("and nothing matches", () => {
      beforeEach(() => {
        serve({ browse: [] });
        renderPage("/places?category=music");
      });

      it("should say so", async () => {
        expect(await screen.findByText("No places match your filters.")).toBeTruthy();
      });
    });

    describe("and the feed fails", () => {
      beforeEach(() => {
        serve({ browse: new Error("Catalyst returned 502") });
        ({ user } = renderPage());
      });

      it("should show the error", async () => {
        expect((await screen.findByRole("alert", { name: "" })).textContent).toBe(LOAD_ERROR);
      });

      describe("and the feed answers again on Retry", () => {
        beforeEach(async () => {
          await screen.findByRole("alert", { name: "" });
          serve({ browse: [destination({ title: "Back" })] });
          await user.click(screen.getByRole("button", { name: "Retry" }));
        });

        it("should recover", async () => {
          expect(await screen.findByRole("link", { name: "Back" })).toBeTruthy();
        });
      });
    });

    describe("and the document answered 503", () => {
      beforeEach(() => {
        serve({ browse: [destination({ title: "Back" })] });
        ({ user } = renderPage("/places", DESKTOP, true));
      });

      it("should show the error", async () => {
        expect((await screen.findByRole("alert", { name: "" })).textContent).toBe(LOAD_ERROR);
      });

      it("should not read again until Retry", async () => {
        await screen.findByRole("alert", { name: "" });
        expect(fetchDestinations).not.toHaveBeenCalledWith(expect.objectContaining({ limit: 48 }), expect.anything());
        expect(screen.queryByText("Loading places…")).toBeNull();
      });

      describe("and the visitor clicks Retry", () => {
        beforeEach(async () => {
          await screen.findByRole("alert", { name: "" });
          await user.click(screen.getByRole("button", { name: "Retry" }));
        });

        it("should read the feed", async () => {
          expect(await screen.findByRole("link", { name: "Back" })).toBeTruthy();
        });
      });
    });

    describe("and the document answered 503 and the view changes", () => {
      let select: HTMLElement;

      beforeEach(async () => {
        serve({ browse: [destination({ title: "Music place" })] });
        ({ user } = renderPage("/places", DESKTOP, true));
        await screen.findByRole("alert", { name: "" });
        [select] = screen.getAllByRole("combobox", { name: "Category" });
        await pickCategory(user, select!, "Music");
      });

      it("should read normally", async () => {
        expect(await screen.findByRole("link", { name: "Music place" })).toBeTruthy();
        expect(screen.queryByRole("alert", { name: "" })).toBeNull();
      });

      describe("and the view changes back to all", () => {
        beforeEach(async () => {
          await screen.findByRole("link", { name: "Music place" });
          await pickCategory(user, select!, "Any Category");
        });

        it("should still read normally", async () => {
          await waitFor(() => expect(location()).toBe("/places"));
          expect(await screen.findByRole("link", { name: "Music place" })).toBeTruthy();
          expect(screen.queryByRole("alert", { name: "" })).toBeNull();
        });
      });
    });

    describe("and a whole page is hidden", () => {
      beforeEach(() => {
        serve({ browse: Array.from({ length: 48 }, (_, i) => destination({ id: `e${i}`, title: "Empty" })), total: 100 });
        renderPage();
      });

      it("should offer the next page", async () => {
        expect(await screen.findByRole("button", { name: "Load more places" })).toBeTruthy();
      });

      it("should not claim the catalogue is empty", async () => {
        await screen.findByRole("button", { name: "Load more places" });
        expect(screen.queryByText("No places match your filters.")).toBeNull();
      });
    });

    describe("and the catalogue has more than one page", () => {
      let more: HTMLElement;

      beforeEach(async () => {
        serve({ browse: pageOf("p"), total: 100 });
        ({ user } = renderPage());
        more = await screen.findByRole("button", { name: "Load more places" });
      });

      describe("and the visitor loads more", () => {
        beforeEach(async () => {
          await user.click(more);
        });

        it("should load the next page from the offset after the first", async () => {
          await waitFor(() => expect(fetchDestinations).toHaveBeenCalledWith(expect.objectContaining({ offset: 48 }), expect.anything()));
        });
      });

      describe("and the next page repeats a row", () => {
        beforeEach(async () => {
          serve({ browse: [destination({ id: "p47", title: "Place 47" }), destination({ id: "new", title: "New" })], total: 100 });
          await user.click(more);
          await screen.findByRole("link", { name: "New" });
        });

        it("should list the repeated row once", () => {
          expect(screen.getAllByRole("link", { name: "Place 47" })).toHaveLength(1);
        });
      });

      describe("and the next page fails", () => {
        beforeEach(async () => {
          serve({ browse: new Error("timeout") });
          await user.click(more);
        });

        it("should show the error", async () => {
          expect((await screen.findByRole("alert", { name: "" })).textContent).toBe(LOAD_ERROR);
        });

        it("should keep the loaded cards", async () => {
          await screen.findByRole("alert", { name: "" });
          expect(screen.getByRole("link", { name: "Place 0" })).toBeTruthy();
        });

        describe("and the next page answers on Retry", () => {
          beforeEach(async () => {
            await screen.findByRole("alert", { name: "" });
            serve({ browse: [destination({ id: "next", title: "Next page" })], total: 100 });
            await user.click(screen.getByRole("button", { name: "Retry" }));
          });

          it("should list the next page", async () => {
            expect(await screen.findByRole("link", { name: "Next page" })).toBeTruthy();
          });
        });
      });
    });

    describe("and the places have creators", () => {
      let more: HTMLElement;

      beforeEach(async () => {
        serve({
          browse: Array.from({ length: 48 }, (_, i) => destination({ id: `p${i}`, title: `Place ${i}`, owner: owner(i + 1) })),
          total: 100,
        });
        ({ user } = renderPage());
        more = await screen.findByRole("button", { name: "Load more places" });
        await waitFor(() => expect(fetch).toHaveBeenCalledOnce());
      });

      describe("and the next page adds a new creator", () => {
        beforeEach(async () => {
          serve({ browse: [destination({ id: "p0", owner: owner(1) }), destination({ id: "new", title: "New", owner: owner(99) })], total: 100 });
          await user.click(more);
          await screen.findByRole("link", { name: "New" });
        });

        it("should read the faces of the new page's creators only", async () => {
          await waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
          const body = JSON.parse(String((vi.mocked(fetch).mock.calls[1] as unknown as [string, RequestInit])[1].body)) as { ids: string[] };
          expect(body.ids).toEqual([owner(99)]);
        });
      });
    });
  });

  describe("when the view changes", () => {
    describe("and the visitor picks a section", () => {
      beforeEach(async () => {
        serve({ browse: [destination()] });
        ({ user } = renderPage());
        await user.click(await screen.findByRole("button", { name: "Favourites" }));
      });

      it("should put the section in ?tab and mark it pressed", async () => {
        await waitFor(() => expect(location()).toBe("/places?tab=favourites"));
        expect(screen.getByRole("button", { name: "Favourites" }).getAttribute("aria-pressed")).toBe("true");
      });

      describe("and then Explore all", () => {
        beforeEach(async () => {
          await waitFor(() => expect(location()).toBe("/places?tab=favourites"));
          await user.click(screen.getByRole("button", { name: "Explore all" }));
        });

        it("should drop ?tab", async () => {
          await waitFor(() => expect(location()).toBe("/places"));
        });
      });
    });

    describe("and the visitor picks a category", () => {
      beforeEach(async () => {
        serve({ browse: [destination()] });
        ({ user } = renderPage());
        const [select] = await screen.findAllByRole("combobox", { name: "Category" });
        await pickCategory(user, select!, "Music");
      });

      it("should put the category in ?category", async () => {
        await waitFor(() => expect(location()).toBe("/places?category=music"));
      });

      it("should filter the feed", async () => {
        await waitFor(() =>
          expect(fetchDestinations).toHaveBeenCalledWith(expect.objectContaining({ categories: "music" }), expect.anything()),
        );
      });

      describe("and then removes it from the chip", () => {
        beforeEach(async () => {
          await user.click(await screen.findByRole("button", { name: "Remove filter: Music" }));
        });

        it("should clear ?category", async () => {
          await waitFor(() => expect(location()).toBe("/places"));
        });
      });
    });

    describe("and the visitor types a search", () => {
      beforeEach(async () => {
        serve({ browse: [destination()], live: [destination({ id: "live", user_count: 3 })] });
        ({ user } = renderPage());
      });

      it("should show Live Now before the search", async () => {
        expect(await screen.findByRole("heading", { name: "Live Now" })).toBeTruthy();
      });

      describe("and typing pauses", () => {
        const plazaOption = () => screen.findByRole("option", { name: /Plaza/ }, { timeout: 5_000 });

        beforeEach(async () => {
          await screen.findByRole("heading", { name: "Live Now" });
          await user.type(screen.getByRole("combobox", { name: "Search places" }), "plaza");
        });

        it("should put the search in ?search", async () => {
          await waitFor(() => expect(location()).toBe("/places?search=plaza"));
        });

        it("should open a keyboard-selected suggestion and restore the filtered list on Back", async () => {
          const option = await plazaOption();
          expect(option.getAttribute("href")).toBe("/places/plaza");
          await user.keyboard("{ArrowDown}");
          expect(screen.getByRole("combobox", { name: "Search places" }).getAttribute("aria-activedescendant")).toBe(option.id);
          await user.keyboard("{Enter}");
          expect((await screen.findByText("Place page")).textContent).toBe("Place page");
          expect(location()).toBe("/places/plaza");
          await user.click(screen.getByRole("button", { name: "Back to Places" }));
          await waitFor(() => expect(location()).toBe("/places?search=plaza"));
          expect(screen.getByRole("combobox", { name: "Search places" })).toHaveProperty("value", "plaza");
        });

        it("should dismiss suggestions with Escape and keep the filtered grid", async () => {
          await plazaOption();
          await user.keyboard("{Escape}");
          expect(screen.queryByRole("listbox", { name: "Search places" })).toBeNull();
          expect(location()).toBe("/places?search=plaza");
          expect(screen.getByRole("list", { name: "Explore all" })).toBeTruthy();
        });

        describe("and the visitor clicks the focused field after Escape", () => {
          beforeEach(async () => {
            await plazaOption();
            await user.keyboard("{Escape}");
            await user.click(screen.getByRole("combobox", { name: "Search places" }));
          });

          it("should reopen suggestions for the current query", () => {
            expect(screen.getByRole("option", { name: /Plaza/ })).toBeTruthy();
          });
        });

        describe("and the visitor tabs from a highlighted suggestion to Clear search", () => {
          beforeEach(async () => {
            await plazaOption();
            await user.keyboard("{ArrowDown}");
            await user.tab();
          });

          it("should dismiss the suggestions as focus leaves the field", () => {
            expect(document.activeElement).toBe(screen.getByRole("button", { name: "Clear search" }));
            expect(screen.queryByRole("listbox", { name: "Search places" })).toBeNull();
          });
        });

        it("should keep a modified suggestion click in the browser's hands", async () => {
          const option = await plazaOption();
          const event = new MouseEvent("click", { bubbles: true, cancelable: true, ctrlKey: true });
          fireEvent(option, event);
          expect(event.defaultPrevented).toBe(false);
          expect(option.getAttribute("href")).toBe("/places/plaza");
          expect(location()).toBe("/places?search=plaza");
        });

        it("should remove stale options immediately while the next search is waiting", async () => {
          await waitFor(() => expect(location()).toBe("/places?search=plaza"));
          await plazaOption();
          fireEvent.change(screen.getByRole("combobox", { name: "Search places" }), { target: { value: "plazas" } });
          expect(screen.queryByRole("listbox", { name: "Search places" })).toBeNull();
        });

        it("should search the feed and collapse Live Now", async () => {
          await waitFor(() => expect(fetchDestinations).toHaveBeenCalledWith(expect.objectContaining({ search: "plaza" }), expect.anything()));
          expect(screen.queryByRole("heading", { name: "Live Now" })).toBeNull();
        });
      });
    });

    describe("and a later page of search results fails", () => {
      beforeEach(async () => {
        serve({ browse: pageOf("p"), total: 100 });
        ({ user } = renderPage("/places?search=place"));
        const more = await screen.findByRole("button", { name: "Load more places" });
        serve({ browse: new Error("timeout") });
        await user.click(more);
        await screen.findByRole("alert", { name: "" });
        await user.click(screen.getByRole("combobox", { name: "Search places" }));
      });

      it("should offer suggestions from the loaded page", () => {
        expect(screen.getByRole("option", { name: /Place 0/ })).toBeTruthy();
      });
    });

    describe("and the search has no matches", () => {
      beforeEach(async () => {
        serve({ browse: [] });
        ({ user } = renderPage("/places?search=missing"));
        await screen.findByText("No places match your filters.");
        await user.click(await screen.findByRole("combobox", { name: "Search places" }));
        await user.keyboard("{ArrowDown}{Enter}");
      });

      it("should keep the search in place without offering a destination", () => {
        expect(screen.queryByRole("listbox", { name: "Search places" })).toBeNull();
        expect(location()).toBe("/places?search=missing");
      });
    });

    it("should return to the same category after closing a World opened from a mobile card", async () => {
      serve({ browse: [studio] });
      const { user } = renderPage("/places?category=music", { kind: "mobile" });
      await user.click(await screen.findByRole("link", { name: "Studio" }));
      await user.click(await screen.findByRole("button", { name: "Close" }));
      await screen.findByRole("button", { name: "Remove filter: Music" });
      expect(location()).toBe("/places?category=music");
    });

    it("should close a direct World link to Places without relying on a previous entry", async () => {
      serve({ browse: [studio] });
      const { user } = renderPage("/places/world/studio.dcl.eth");
      await user.click(await screen.findByRole("button", { name: "Close" }));
      await screen.findByRole("combobox", { name: "Search places" });
      expect(location()).toBe("/places");
    });

    describe("and a matching World is selected", () => {
      beforeEach(async () => {
        serve({ browse: [studio] });
        ({ user } = renderPage("/places?search=studio", { kind: "mobile" }));
        await user.click(await screen.findByRole("combobox", { name: "Search places" }));
      });

      it("should open the canonical World detail from the suggestion", async () => {
        await user.click(await screen.findByRole("option", { name: /Studio/ }));
        await screen.findByRole("button", { name: "Close" });
        expect(location()).toBe("/places/world/studio.dcl.eth");
      });

      it("should restore the search and filtered grid when the visitor closes the detail", async () => {
        await user.click(await screen.findByRole("option", { name: /Studio/ }));
        await user.click(await screen.findByRole("button", { name: "Close" }));
        expect(await screen.findByRole("combobox", { name: "Search places" })).toHaveProperty("value", "studio");
        expect(location()).toBe("/places?search=studio");
        const grid = await screen.findByRole("list", { name: "Explore all" });
        expect(within(grid).getByRole("link", { name: "Studio" })).toBeTruthy();
      });
    });

    describe("and the search is shorter than three characters", () => {
      beforeEach(async () => {
        serve({ browse: [destination()] });
        renderPage("/places?search=ab");
        await screen.findByRole("list", { name: "Explore all" });
      });

      it("should keep it in the search box", () => {
        expect(screen.getByRole("combobox", { name: "Search places" })).toHaveProperty("value", "ab");
      });

      it("should not send it", () => {
        expect(fetchDestinations).not.toHaveBeenCalledWith(expect.objectContaining({ search: "ab" }), expect.anything());
      });
    });
  });

  describe("when a member section is open", () => {
    describe("and the visitor is signed out", () => {
      beforeEach(async () => {
        serve({ member: [destination()] });
        ({ user } = renderPage("/places?tab=favourites"));
        await user.click(await screen.findByRole("button", { name: "Sign In" }));
      });

      it("should explain what signing in gives", () => {
        expect(screen.getByText("Sign in and favourite places to find them here.")).toBeTruthy();
      });

      it("should ask them to sign in", () => {
        expect(openSignIn).toHaveBeenCalledOnce();
      });

      it("should read nothing for them", () => {
        expect(fetchDestinations).not.toHaveBeenCalledWith(expect.objectContaining({ only_favorites: true }), expect.anything());
      });
    });

    describe("and the visitor is signed in", () => {
      beforeEach(() => {
        auth.current = { isConnected: true, identity: { signer: MEMBER } };
      });

      describe("and the section is favourites", () => {
        beforeEach(() => {
          serve({ member: [destination({ title: "Saved" })] });
          renderPage("/places?tab=favourites");
        });

        it("should list the member's favourites", async () => {
          expect(await screen.findByRole("link", { name: "Saved" })).toBeTruthy();
        });

        it("should read them signed as the member", async () => {
          await screen.findByRole("link", { name: "Saved" });
          expect(fetchDestinations).toHaveBeenCalledWith(
            expect.objectContaining({ only_favorites: true }),
            expect.objectContaining({ identity: auth.current.identity }),
          );
        });
      });

      describe.each([
        ["favourites", null],
        ["my", null],
        ["my", "https://example.com/v2/map.png"],
        ["favourites", "https://example.com/bafkreidj26s7aenyxfthfdibnqonzqm5ptc4iamml744gmcyuokewkr76y"],
      ])("and the %s section has a row with cover %s", (tab, image) => {
        beforeEach(() => {
          serve({ member: [destination({ title: "Empty", image })] });
          renderPage(`/places?tab=${tab}`);
        });

        it("should preserve the row", async () => {
          expect(await screen.findByRole("link", { name: "Empty" })).toBeTruthy();
        });
      });

      describe("and the section is the member's own places", () => {
        beforeEach(() => {
          serve({ member: [] });
          renderPage("/places?tab=my");
        });

        it("should say they have published none", async () => {
          expect(await screen.findByText("You haven't published any places yet.")).toBeTruthy();
        });

        it("should list them by the member's address", async () => {
          await screen.findByText("You haven't published any places yet.");
          expect(fetchDestinations).toHaveBeenCalledWith(expect.objectContaining({ owner: MEMBER }), expect.anything());
        });
      });

      describe("and a favourite with people in it is opened on desktop", () => {
        beforeEach(async () => {
          serve({ member: [destination({ title: "Busy favourite", user_count: 7 })] });
          ({ user } = renderPage("/places?tab=favourites"));
          await user.click(await screen.findByRole("link", { name: "Busy favourite" }));
        });

        it("should open JUMP IN", () => {
          expect(screen.getByRole("dialog", { name: "Busy favourite" })).toBeTruthy();
        });

        it("should show how many people are in it", () => {
          expect(screen.getByRole("img", { name: "7 people in-world" })).toBeTruthy();
        });
      });

      describe("and the account switches and then signs out", () => {
        beforeEach(async () => {
          serve({ member: [destination({ title: "Old account scene" })] });
          ({ user, client } = renderPage("/places?tab=favourites"));
          await screen.findByRole("link", { name: "Old account scene" });
          client.setQueryData(["private", MEMBER, "places", "mine"], { data: [destination({ title: "Private mine" })] });
          auth.current = { isConnected: true, identity: { signer: "0x00000000000000000000000000000000000000dd" } };
          serve({ member: [destination({ title: "New account scene" })] });
        });

        it("should remove old account caches and rows on account switch and sign-out", async () => {
          await user.click(screen.getByRole("button", { name: "My places" }));
          await screen.findByRole("link", { name: "New account scene" });
          expect(screen.queryByRole("link", { name: "Old account scene" })).toBeNull();
          expect(client.getQueriesData({ queryKey: ["private", MEMBER] })).toEqual([]);
          await user.click(screen.getByRole("button", { name: "Favourites" }));
          await screen.findByRole("link", { name: "New account scene" });
          auth.current = { isConnected: false, identity: null };
          await user.click(screen.getByRole("button", { name: "My places" }));
          await screen.findByRole("button", { name: "Sign In" });
          expect(screen.queryByRole("link", { name: "New account scene" })).toBeNull();
          expect(client.getQueriesData({ queryKey: ["private"] })).toEqual([]);
        });
      });

      describe("and the account switches while a read is pending", () => {
        let signal: AbortSignal | undefined;
        let finish: (page: { data: Destination[]; total: number; received: number; copy: null }) => void;
        let latePage: { data: Destination[]; total: number; received: number; copy: null };

        beforeEach(async () => {
          signal = undefined;
          latePage = { data: [destination({ title: "Late private scene" })], total: 1, received: 1, copy: null };
          vi.mocked(fetchDestinations).mockImplementation((_params, options) => {
            if (!options?.identity) return Promise.resolve({ data: [], total: 0, received: 0, copy: null });
            signal = options.signal;
            return new Promise((resolve) => {
              finish = resolve;
            });
          });
          ({ user, client } = renderPage("/places?tab=favourites"));
          await waitFor(() => expect(signal).toBeDefined());
          auth.current = { isConnected: true, identity: { signer: "0x00000000000000000000000000000000000000dd" } };
          serve({ member: [destination({ title: "Current account" })] });
          await user.click(screen.getByRole("button", { name: "My places" }));
          await screen.findByRole("link", { name: "Current account" });
        });

        it("should abort the old account's pending read", () => {
          expect(signal?.aborted).toBe(true);
        });

        describe("and the old read resolves late", () => {
          beforeEach(async () => {
            await act(async () => finish(latePage));
          });

          it("should not render its result", () => {
            expect(screen.queryByRole("link", { name: "Late private scene" })).toBeNull();
          });

          it("should not cache its result", () => {
            expect(client.getQueriesData({ queryKey: ["private", MEMBER] })).toEqual([]);
          });
        });
      });

      describe("and the member read fails", () => {
        beforeEach(() => {
          serve({ member: new Error("401") });
          renderPage("/places?tab=favourites");
        });

        it("should show the error", async () => {
          expect((await screen.findByRole("alert", { name: "" })).textContent).toBe(LOAD_ERROR);
        });

        it("should offer Retry", async () => {
          await screen.findByRole("alert", { name: "" });
          expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
        });
      });
    });
  });

  describe("when a card is opened", () => {
    describe("and the scene is empty on desktop", () => {
      let link: HTMLElement;
      let dialog: HTMLElement;

      beforeEach(async () => {
        serve({ browse: [destination({ title: "Quiet", description: "Come by" })] });
        ({ user } = renderPage());
        link = await screen.findByRole("link", { name: "Quiet" });
        await user.click(link);
        dialog = screen.getByRole("dialog", { name: "Quiet" });
      });

      it("should open JUMP IN in place", () => {
        expect(location()).toBe("/places");
      });

      it("should link Jump in to /play", () => {
        expect(
          within(dialog)
            .getByRole("link", { name: /Jump in/ })
            .getAttribute("href"),
        ).toMatch(/^\/play/);
      });

      it("should send a signed-out visitor to sign-in before rating or saving", async () => {
        for (const action of ["Like", "Dislike", "Favorite"]) await user.click(within(dialog).getByRole("button", { name: action }));
        expect(openSignIn).toHaveBeenCalledTimes(3);
      });

      it("should show the description", () => {
        expect(within(dialog).getByText("Come by")).toBeTruthy();
      });

      it("should open the shared place dialog and close on Escape, returning focus to the card", () => {
        expect(dialog.tagName).toBe("DIALOG");
        expect(dialog.getAttribute("data-layout")).toBe("detail");
        // The native dialog keeps focus inside in a browser; jsdom does not move it, so Escape goes to the dialog.
        fireEvent.keyDown(dialog, { key: "Escape" });
        expect(screen.queryByRole("dialog")).toBeNull();
        expect(document.activeElement).toBe(link);
      });
    });

    describe("and the visitor copies its link", () => {
      let writeText: ReturnType<typeof vi.fn>;

      beforeEach(async () => {
        serve({ browse: [destination({ title: "Quiet" })] });
        ({ user } = renderPage());
        await user.click(await screen.findByRole("link", { name: "Quiet" }));
        writeText = vi.fn().mockRejectedValueOnce(new Error("denied")).mockResolvedValueOnce(undefined);
        Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
      });

      it("should stay silent when the clipboard refuses and confirm once it accepts", async () => {
        await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Share Quiet" }));
        await user.click(screen.getByRole("menuitem", { name: "Copy link" }));
        await waitFor(() => expect(writeText).toHaveBeenCalledOnce());
        expect(screen.queryByText("Copied!")).toBeNull();
        await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Share Quiet" }));
        await user.click(screen.getByRole("menuitem", { name: "Copy link" }));
        expect(await screen.findByText("Copied!")).toBeTruthy();
        expect(writeText).toHaveBeenLastCalledWith(`${window.location.origin}/places/plaza`);
      });
    });

    describe("and it is in Live Now", () => {
      beforeEach(async () => {
        serve({ browse: [destination({ id: "other", title: "Other" })], live: [destination({ title: "Was busy", user_count: 1 })] });
        ({ user } = renderPage());
        const group = await screen.findByRole("group", { name: "Live Now" });
        await user.click(within(group).getByRole("link", { name: "Was busy" }));
      });

      it("should open the place page", async () => {
        expect(await screen.findByText("Place page")).toBeTruthy();
      });

      it("should not open the modal", async () => {
        await screen.findByText("Place page");
        expect(screen.queryByRole("dialog")).toBeNull();
      });
    });

    describe("and the scene has people in it", () => {
      beforeEach(async () => {
        serve({ browse: [destination({ title: "Busy", user_count: 2 })] });
        ({ user } = renderPage("/places?category=music"));
        await user.click(await screen.findByRole("link", { name: "Busy" }));
      });

      it("should follow the link", async () => {
        expect(await screen.findByText("Place page")).toBeTruthy();
      });
    });

    describe("and the visitor is on a phone", () => {
      beforeEach(async () => {
        serve({ browse: [destination({ title: "Quiet" })] });
        ({ user } = renderPage("/places", { kind: "mobile", os: "android" }));
        await user.click(await screen.findByRole("link", { name: "Quiet" }));
      });

      it("should follow the link", async () => {
        expect(await screen.findByText("Place page")).toBeTruthy();
      });

      it("should not open the modal", async () => {
        await screen.findByText("Place page");
        expect(screen.queryByRole("dialog")).toBeNull();
      });
    });
  });
});

describe("when the flags set Live Now's head count", () => {
  it("should leave out scenes under the loader's head count", async () => {
    serve({ browse: [], live: [destination({ id: "busy", title: "Busy", user_count: 6 }), destination({ id: "quiet", title: "Quiet", user_count: 2 })] });
    renderPage("/places", DESKTOP, false, "sid", 5);
    const group = await screen.findByRole("group", { name: "Live Now" });
    expect(within(group).getByRole("link", { name: "Busy" })).toBeTruthy();
    expect(within(group).queryByRole("link", { name: "Quiet" })).toBeNull();
  });

  it("should keep every scene when the loader hands no head count", async () => {
    serve({ browse: [], live: [destination({ id: "plaza", title: "Plaza", user_count: 0 })] });
    renderPage();
    const group = await screen.findByRole("group", { name: "Live Now" });
    expect(within(group).getByRole("link", { name: "Plaza" })).toBeTruthy();
  });
});

describe("when navigating to /places in the browser", () => {
  const FLAG = "dapps-places-live-min-user";

  beforeEach(() => {
    resetPlacesFlagsRead();
    primeRemoteFlags(null);
  });

  it("should read the head count from this server's flags once per document", async () => {
    const fetchMock = vi.fn(async () => Response.json({ flags: { [FLAG]: true }, variants: { [FLAG]: "5" } }));
    vi.stubGlobal("fetch", fetchMock);
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 5 });
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 5 });
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock).toHaveBeenCalledWith("/internal/feature-flags?variants=1", expect.anything());
  });

  it("should hand 0 while the flag is off", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({ flags: { [FLAG]: false }, variants: { [FLAG]: "5" } })));
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 0 });
  });

  describe("and the server already rendered this document with a head count", () => {
    let fetchMock: ReturnType<typeof vi.fn>;

    beforeEach(async () => {
      serve({ browse: [], live: [destination({ id: "busy", title: "Busy", user_count: 6 })] });
      renderPage("/places", DESKTOP, false, "sid", 5);
      await screen.findByRole("group", { name: "Live Now" });
      fetchMock = vi.fn(async () => new Response("down", { status: 503 }));
      vi.stubGlobal("fetch", fetchMock);
    });

    it("should keep the server's head count on the next navigation without reading the flags", async () => {
      await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 5 });
      expect(fetchMock).not.toHaveBeenCalled();
    });
  });

  it("should keep the head count of a successful read when a later navigation follows", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({ flags: { [FLAG]: true }, variants: { [FLAG]: "5" } })));
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 5 });
    const failing = vi.fn(async () => new Response("down", { status: 503 }));
    vi.stubGlobal("fetch", failing);
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 5 });
    expect(failing).not.toHaveBeenCalled();
  });

  it("should hand 0 and not ask again on the next navigation when the flags cannot be read", async () => {
    const fetchMock = vi.fn(async () => new Response("down", { status: 503 }));
    vi.stubGlobal("fetch", fetchMock);
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 0 });
    await expect(clientLoader()).resolves.toEqual({ liveMinUsers: 0 });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
