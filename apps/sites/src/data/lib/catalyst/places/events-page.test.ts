import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { CatalystError } from "../client";
import * as events from "./events";
import {
  CALENDAR_LIMIT,
  DATED_MAX_READS,
  DATED_PAGE_LIMIT,
  PAGE_OVERLAP,
  RECURRING_MAX_READS,
  RECURRING_PAGE_LIMIT,
  eventsAgentData,
  eventsPageKeys,
  fetchCalendar,
  fetchEventDetail,
  fetchLiveNow,
  fetchUpcoming,
  readEventId,
  readPlaceTarget,
} from "./events-page";

afterEach(() => vi.restoreAllMocks());

const event = (overrides: Partial<events.Event>) =>
  ({ id: "e1", live: false, approved: true, ...overrides }) as events.Event;

describe("eventsPageKeys", () => {
  describe("when keying event details", () => {
    it("should give every event its own entry", () => {
      expect(eventsPageKeys.detail("a")).not.toEqual(eventsPageKeys.detail("b"));
    });
  });

  describe("when keying place targets", () => {
    it("should give every position its own entry", () => {
      expect(eventsPageKeys.place({ position: [1, 2] })).not.toEqual(eventsPageKeys.place({ position: [2, 1] }));
    });

    it("should keep a World apart from a position", () => {
      expect(eventsPageKeys.place({ world: "a.dcl.eth" })).not.toEqual(eventsPageKeys.place({ position: [0, 0] }));
    });
  });

  describe("when keying the page's public reads", () => {
    it.each([
      ["live", () => eventsPageKeys.live()],
      ["upcoming", () => eventsPageKeys.upcoming()],
      ["calendar", () => eventsPageKeys.calendar()],
      ["dated calendar", () => eventsPageKeys.calendar("2099-06-03T00:00:00.000Z")],
    ])("should keep the %s key out of the private prefix", (_name, key) => {
      expect(key()[0]).toBe("events");
    });
  });
});

describe("eventsPageKeys.calendar", () => {
  describe("when a dated read and the undated one are keyed", () => {
    it("should keep them apart, and the undated key as it was", () => {
      expect(eventsPageKeys.calendar()).toEqual(["events", "calendar"]);
      expect(eventsPageKeys.calendar("2099-06-03T00:00:00.000Z")).not.toEqual(eventsPageKeys.calendar());
    });
  });
});

describe("readPlaceTarget", () => {
  describe("when the link carries a bare World name, as older share links do", () => {
    it("should expand it", () => {
      expect(readPlaceTarget(new URLSearchParams("world=Brai"))).toEqual({ world: "brai.dcl.eth" });
    });
  });

  describe("when the link carries both a World and a position", () => {
    it("should prefer the World", () => {
      expect(readPlaceTarget(new URLSearchParams("world=a.eth&position=1,2"))).toEqual({ world: "a.eth" });
    });
  });

  describe("when the position uses the dot separator", () => {
    it("should read it", () => {
      expect(readPlaceTarget(new URLSearchParams("position=-3.4"))).toEqual({ position: [-3, 4] });
    });
  });

  describe("when the target is malformed", () => {
    it.each(["position=1", "position=a,b", "world=bad name!", "position=1000,1", ""])("should ignore %j", (query) => {
      expect(readPlaceTarget(new URLSearchParams(query))).toBeNull();
    });
  });
});

describe("readEventId", () => {
  describe("when the id is blank", () => {
    it("should read nothing", () => {
      expect(readEventId(new URLSearchParams("id=%20"))).toBeNull();
    });
  });

  describe("when the id is not blank", () => {
    it("should read it", () => {
      expect(readEventId(new URLSearchParams("id=abc"))).toBe("abc");
    });
  });
});

describe("fetchEventDetail", () => {
  describe("when the events service does not know the id", () => {
    beforeEach(() => {
      vi.spyOn(events, "fetchEvent").mockRejectedValueOnce(new CatalystError("missing", "/events", 404));
    });

    it("should answer null", async () => {
      await expect(fetchEventDetail("nope")).resolves.toBeNull();
    });
  });

  describe("when the events service is down", () => {
    beforeEach(() => {
      vi.spyOn(events, "fetchEvent").mockRejectedValueOnce(new CatalystError("down", "/events", 503));
    });

    it("should throw the outage, so the page keeps the link instead of closing it", async () => {
      await expect(fetchEventDetail("e1")).rejects.toThrow("down");
    });
  });

  describe("when the event was rejected or deleted", () => {
    beforeEach(() => {
      vi.spyOn(events, "fetchEvent").mockResolvedValueOnce(event({ deleted_by_admin: true }));
    });

    it("should not open it", async () => {
      await expect(fetchEventDetail("e1")).resolves.toBeNull();
    });
  });
});

describe("fetchCalendar", () => {
  const BEFORE = "2099-06-03T00:00:00.000Z";
  const page = (from: number, count: number, prefix = "e") =>
    Array.from({ length: count }, (_, i) => event({ id: `${prefix}${from + i}` }));
  /** The list as the API serves it: one-time rows `o<n>` and recurring rows `r<n>`, counted per read. */
  const serve = (once: number, recurring: number) =>
    vi.spyOn(events, "fetchEvents").mockImplementation(async (params) => {
      const total = params?.recurrent ? recurring : once;
      const offset = params?.offset ?? 0;
      const rows = page(offset, Math.max(0, Math.min(params?.limit ?? 0, total - offset)), params?.recurrent ? "r" : "o");
      return { data: rows, total: rows.length, received: rows.length };
    });

  describe("when no upper bound is given", () => {
    it("should read the first page alone, as source", async () => {
      const read = vi.spyOn(events, "fetchEvents").mockResolvedValue({ data: page(0, CALENDAR_LIMIT), total: CALENDAR_LIMIT });
      await fetchCalendar({});
      expect(read).toHaveBeenCalledTimes(1);
      expect(read).toHaveBeenCalledWith({ list: "active", limit: CALENDAR_LIMIT }, {});
    });

    it.each([
      [0, 0],
      [199, 199],
      [200, 200],
      [201, 200],
    ])("should show %i active events as %i, stopping at the cap as decentraland.org/events does", async (stored, shown) => {
      const read = serve(stored, 0);
      const result = await fetchCalendar({});
      expect(read).toHaveBeenCalledTimes(1);
      expect(result.map(({ id }) => id)).toEqual(page(0, shown, "o").map(({ id }) => id));
    });
  });

  describe("when an upper bound is given", () => {
    let read: ReturnType<typeof serve>;
    let result: Awaited<ReturnType<typeof fetchCalendar>>;

    beforeEach(async () => {
      read = serve(DATED_PAGE_LIMIT + 10, RECURRING_PAGE_LIMIT + 3);
      result = await fetchCalendar({}, BEFORE);
    });

    it("should read recurring events with every stored date, at the page size that allows", () => {
      expect(read).toHaveBeenCalledWith(
        { list: "active", to: BEFORE, recurrent: true, with_recurrent_dates: true, limit: RECURRING_PAGE_LIMIT, offset: 0 },
        {},
      );
    });

    it("should read one-time events at the list's maximum page", () => {
      expect(read).toHaveBeenCalledWith({ list: "active", to: BEFORE, recurrent: false, limit: DATED_PAGE_LIMIT, offset: 0 }, {});
    });

    it("should start each later page PAGE_OVERLAP rows early and stop at a short page", () => {
      expect(read).toHaveBeenCalledWith(
        expect.objectContaining({ recurrent: false, offset: DATED_PAGE_LIMIT - PAGE_OVERLAP }),
        {},
      );
      expect(read).toHaveBeenCalledTimes(4);
    });

    it("should answer every event of both reads once", () => {
      expect(result).toHaveLength(DATED_PAGE_LIMIT + 10 + RECURRING_PAGE_LIMIT + 3);
      expect(new Set(result.map(({ id }) => id)).size).toBe(result.length);
    });
  });

  describe("when an earlier event ends between two page reads", () => {
    it("should keep the event the shift moves onto the previous page", async () => {
      // The second read sees the list without o0: every row moves up one, so o500 sits at index 499.
      vi.spyOn(events, "fetchEvents").mockImplementation(async (params) => {
        if (params?.recurrent) return { data: [], total: 0, received: 0 };
        const offset = params?.offset ?? 0;
        // 503 rows o0..o502; the second read sees o1..o502.
        const rows = offset === 0 ? page(0, DATED_PAGE_LIMIT, "o") : page(offset + 1, 502 - offset, "o");
        return { data: rows, total: rows.length, received: rows.length };
      });
      const ids = (await fetchCalendar({}, BEFORE)).map(({ id }) => id);
      expect(ids).toContain(`o${DATED_PAGE_LIMIT}`);
    });
  });

  describe.each([
    ["one-time", false, DATED_MAX_READS],
    ["recurring", true, RECURRING_MAX_READS],
  ])("when the %s events fill every page the read may take", (_kind, recurrent, reads) => {
    it("should stop at its page cap and fail instead of answering a truncated calendar", async () => {
      // Only the list under test is full: the other answers one short page, so its read never rejects first.
      const read = serve(recurrent ? 1 : 100_000, recurrent ? 100_000 : 1);
      await expect(fetchCalendar({}, BEFORE)).rejects.toBeInstanceOf(CatalystError);
      expect(read.mock.calls.filter(([params]) => params?.recurrent === recurrent)).toHaveLength(reads);
    });
  });

  describe("when the range holds exactly what the page caps allow", () => {
    it("should answer it whole within DATED_MAX_READS + RECURRING_MAX_READS upstream calls", async () => {
      const once = DATED_MAX_READS * (DATED_PAGE_LIMIT - PAGE_OVERLAP);
      const recurring = RECURRING_MAX_READS * (RECURRING_PAGE_LIMIT - PAGE_OVERLAP);
      const read = serve(once, recurring);
      await expect(fetchCalendar({}, BEFORE)).resolves.toHaveLength(once + recurring);
      expect(read).toHaveBeenCalledTimes(DATED_MAX_READS + RECURRING_MAX_READS);
    });
  });

  describe("when a full page holds rows that failed validation", () => {
    it("should count the received rows, not the valid ones, to decide there is another page", async () => {
      const read = vi.spyOn(events, "fetchEvents").mockImplementation(async (params) =>
        !params?.recurrent && !params?.offset
          ? { data: page(0, DATED_PAGE_LIMIT - 1), total: DATED_PAGE_LIMIT, received: DATED_PAGE_LIMIT, invalidCount: 1 }
          : { data: [], total: 0, received: 0 },
      );
      await fetchCalendar({}, BEFORE);
      expect(read).toHaveBeenCalledWith(expect.objectContaining({ recurrent: false, offset: DATED_PAGE_LIMIT - PAGE_OVERLAP }), {});
    });
  });

  describe("when a later page fails", () => {
    it("should fail the read instead of answering a partial calendar", async () => {
      vi.spyOn(events, "fetchEvents").mockImplementation(async (params) => {
        if (params?.offset) throw new CatalystError("down", "/events", 503);
        const rows = page(0, params?.limit ?? 0, params?.recurrent ? "r" : "o");
        return { data: rows, total: rows.length, received: rows.length };
      });
      await expect(fetchCalendar({}, BEFORE)).rejects.toBeInstanceOf(CatalystError);
    });
  });

  describe("when unapproved events come back", () => {
    it("should leave them out", async () => {
      vi.spyOn(events, "fetchEvents").mockImplementation(async (params) =>
        params?.recurrent
          ? { data: [], total: 0, received: 0 }
          : { data: [event({ id: "ok" }), event({ id: "no", approved: false })], total: 2, received: 2 },
      );
      await expect(fetchCalendar({}, BEFORE)).resolves.toMatchObject([{ id: "ok" }]);
    });
  });
});

describe("fetchUpcoming", () => {
  describe("when the service answers upcoming, live and unapproved events", () => {
    let read: ReturnType<typeof vi.spyOn>;
    let result: Promise<unknown>;

    beforeEach(() => {
      read = vi.spyOn(events, "fetchEvents").mockResolvedValueOnce({
        data: [event({ id: "soon" }), event({ id: "now", live: true }), event({ id: "pending", approved: false })],
        total: 3,
      });
      result = fetchUpcoming({}, Date.parse("2099-06-01T12:00:00Z"));
    });

    it("should leave out live and unapproved events", async () => {
      await expect(result).resolves.toMatchObject([{ id: "soon" }]);
    });

    it("should ask for the next day of upcoming events", async () => {
      await result;
      expect(read).toHaveBeenCalledWith(
        expect.objectContaining({ list: "upcoming", from: "2099-06-01T12:00:00.000Z", to: "2099-06-02T12:00:00.000Z" }),
        {},
      );
    });
  });
});

describe("fetchLiveNow", () => {
  describe("when the feed includes public, private and non-live records", () => {
    beforeEach(() => {
      vi.spyOn(events, "fetchEvents").mockResolvedValueOnce({
        data: [
          event({ id: "live", live: true, connected_addresses: [] }),
          event({ id: "pending", live: true, approved: false }),
          event({ id: "upcoming", live: false }),
        ],
        total: 3,
      });
    });

    it("should request connected players and retain only the public live event", async () => {
      await expect(fetchLiveNow()).resolves.toEqual({ events: [expect.objectContaining({ id: "live", connected_addresses: [] })] });
      expect(events.fetchEvents).toHaveBeenCalledWith(expect.objectContaining({ list: "live", with_connected_users: true }), expect.anything());
    });
  });
});

describe("eventsAgentData", () => {
  describe("when the page dehydrated live and upcoming events", () => {
    let state: Parameters<typeof eventsAgentData>[0];

    beforeEach(() => {
      state = {
        mutations: [],
        queries: [
          {
            queryKey: eventsPageKeys.live(),
            queryHash: "",
            state: { data: { events: [event({ id: "l" })] } },
          },
          { queryKey: eventsPageKeys.upcoming(), queryHash: "", state: { data: [event({ id: "u" })] } },
        ],
      } as never;
    });

    it("should read them", () => {
      expect(eventsAgentData(state)).toMatchObject({ live: [{ id: "l" }], upcoming: [{ id: "u" }] });
    });
  });

  describe("when the state is empty", () => {
    it("should read nothing", () => {
      expect(eventsAgentData(null)).toEqual({ live: [], upcoming: [] });
    });
  });
});
