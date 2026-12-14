// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, within } from "@testing-library/react";
import { renderToString } from "react-dom/server";
import { hydrateRoot, type Root } from "react-dom/client";
import { createMemoryRouter, RouterContextProvider, RouterProvider } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from "vitest";
import { SitesLocaleContext, type SitesLocale } from "@dcl/one-ui";

vi.hoisted(() =>
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshReg$: () => {},
    $RefreshSig$: () => (type: unknown) => type,
  }),
);

vi.mock("@/features/components/chrome/SitesTopBar", () => ({ default: () => null }));
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ identity: null, isConnected: false }) }));
vi.mock("@/core/lib/telemetry/track", () => ({ track: vi.fn() }));
vi.mock("@/data/lib/catalyst/places/events", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/places/events")>()),
  fetchEvents: vi.fn(),
  fetchEvent: vi.fn(),
}));

import { fetchEvents } from "@/data/lib/catalyst/places/events";
import { eventRecord } from "@/features/events/fixtures";
import { loadEventsPage } from "../lib/events-loader";
import Events from "./events";

// 15:00 UTC is noon in Buenos Aires (UTC-3): both zones are on Dec 9.
const NOW = Date.parse("2026-12-09T15:00:00Z");
// Dec 12 01:00 UTC is Dec 11 22:00 in Buenos Aires: the event crosses midnight between the two zones.
const LATE = eventRecord({
  id: "late",
  name: "Late Night",
  start_at: "2026-12-12T01:00:00.000Z",
  next_start_at: "2026-12-12T01:00:00.000Z",
  finish_at: "2026-12-12T02:00:00.000Z",
  next_finish_at: "2026-12-12T02:00:00.000Z",
});

const native = Intl.DateTimeFormat.prototype.formatRange;
/**
 * Date ranges as each engine writes them, forced so the test does not depend on the ICU of the machine running it:
 * Node puts thin spaces around the dash ("Dec 11 – 12, 2026") and none in Spanish ("11–12 dic 2026"), Chrome
 * writes the same with plain spaces, and Safari adds plain spaces in Spanish too ("11 – 12 dic 2026").
 */
function engine(kind: "node" | "chrome" | "safari") {
  vi.spyOn(Intl.DateTimeFormat.prototype, "formatRange").mockImplementation(function (
    this: Intl.DateTimeFormat,
    start,
    end,
  ) {
    const plain = native.call(this, start, end).replace(/[\u2009\u202f]/g, " ");
    if (kind === "node") return plain.replace(/ – /g, "\u2009–\u2009");
    return kind === "safari" ? plain.replace(/(\d)–(\d)/g, "$1 – $2") : plain;
  });
}

function tree(path: string, data: unknown, locale: SitesLocale) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const router = createMemoryRouter([{ id: "events", path: "/events", Component: Events as never }], {
    initialEntries: [path],
    hydrationData: { loaderData: { events: data } },
  });
  return (
    <SitesLocaleContext.Provider value={{ locale, onSelect: () => {} }}>
      <QueryClientProvider client={client}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    </SitesLocaleContext.Provider>
  );
}

const zone = process.env.TZ;
let hydrated: Root | undefined;
let container: HTMLDivElement;
let recover: Mock<(error: unknown) => void>;

/** The first document rendered in UTC by the server, then hydrated by a browser in Buenos Aires. */
async function open(path: string, { browser = "chrome", locale = "en" }: { browser?: "chrome" | "safari"; locale?: SitesLocale } = {}) {
  process.env.TZ = "UTC";
  engine("node");
  const loaded = (await loadEventsPage(new Request(`https://example.org${path}`), new RouterContextProvider())) as unknown as {
    data: unknown;
  };
  container = document.createElement("div");
  container.innerHTML = renderToString(tree(path, loaded.data, locale));
  document.body.append(container);
  const server = container.innerHTML;
  vi.restoreAllMocks();
  process.env.TZ = "America/Argentina/Buenos_Aires";
  engine(browser);
  recover = vi.fn<(error: unknown) => void>();
  await act(async () => {
    hydrated = hydrateRoot(container, tree(path, loaded.data, locale), { onRecoverableError: recover });
  });
  return server;
}

/** The days All Events shows, as their labels in the day navigation. */
const shownDays = () =>
  [...container.querySelectorAll<HTMLElement>('#all-events nav li')].map((day) => day.textContent);
const allEvents = () => container.querySelector<HTMLElement>("#all-events")!;
const lateTime = () => within(allEvents()).getAllByRole("link", { name: "Late Night" })[0]!.closest("li, article")!.querySelector("time");

describe("when a /events link is rendered on a UTC server and hydrated in another zone", () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
    // The calendar is the "active" list; a dated read asks for one-time and recurring events apart.
    vi.mocked(fetchEvents).mockImplementation(async (params) =>
      params?.list === "active" && !params.recurrent ? { data: [LATE], total: 1 } : { data: [], total: 0 },
    );
    vi.stubGlobal("fetch", vi.fn(async () => Response.json([])));
  });

  afterEach(async () => {
    if (hydrated) await act(async () => hydrated?.unmount());
    hydrated = undefined;
    container?.remove();
    if (zone === undefined) delete process.env.TZ;
    else process.env.TZ = zone;
    vi.useRealTimers();
    vi.resetAllMocks();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  describe("and the link names a range that crosses midnight UTC", () => {
    let server: string;

    beforeEach(async () => {
      server = await open("/events?from=2026-12-11&to=2026-12-12");
    });

    it("should write the event at its UTC time in the document", () => {
      expect(server).toContain("1:00 AM");
    });

    it("should hydrate without a mismatch", () => {
      expect(recover).not.toHaveBeenCalled();
    });

    it("should show the link's two days", () => {
      expect(shownDays()).toHaveLength(2);
    });

    it("should move the event to the viewer's local time after hydration", () => {
      expect(lateTime()?.textContent).toBe("10:00 PM");
    });
  });

  describe("and a Spanish reader opens a range in Safari", () => {
    beforeEach(async () => {
      await open("/events?from=2026-12-11&to=2026-12-12", { browser: "safari", locale: "es" });
    });

    it("should hydrate without a mismatch and keep the link's two days", () => {
      expect(recover).not.toHaveBeenCalled();
      expect(shownDays()).toHaveLength(2);
    });
  });

  describe("and the link names a single day", () => {
    beforeEach(async () => {
      await open("/events?from=2026-12-11&to=2026-12-11");
    });

    it("should hydrate without a mismatch and show the one day", () => {
      expect(recover).not.toHaveBeenCalled();
      expect(shownDays()).toHaveLength(1);
    });
  });

  describe.each(["/events?from=2026-12-11", "/events?from=2026-02-30&to=2026-12-12", "/events?from=2026-12-12&to=2026-12-11"])(
    "and the range in %s is missing, invalid or reversed",
    (path) => {
      beforeEach(async () => {
        await open(path);
      });

      it("should hydrate without a mismatch and fall back to the days from today", () => {
        expect(recover).not.toHaveBeenCalled();
        expect(shownDays().length).toBeGreaterThan(0);
      });
    },
  );
});
