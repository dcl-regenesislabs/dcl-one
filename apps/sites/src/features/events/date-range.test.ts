import { describe, expect, it } from "vitest";

import {
  addDays,
  calendarBound,
  dayBounds,
  rangeUpperBound,
  readDateRange,
  readStartDate,
  withPagedDate,
  withStartDate,
} from "./date-range";
import { eventRecord } from "./fixtures";
import { bucketByDay, dayKey, visibleDays } from "./view";

const TODAY = "2026-12-07";
const read = (query: string) => readDateRange(new URLSearchParams(query), TODAY);

describe("readDateRange", () => {
  describe("when the link names a range inside the page's year", () => {
    it("should read both dates as given, both inclusive", () => {
      expect(read("from=2026-12-10&to=2026-12-12")).toEqual({ start: "2026-12-10", end: "2026-12-12" });
    });

    it("should read a one-day range", () => {
      expect(read("from=2026-12-07&to=2026-12-07")).toEqual({ start: TODAY, end: TODAY });
    });
  });

  describe("when the range starts before today", () => {
    it("should start it today", () => {
      expect(read("from=2026-12-01&to=2026-12-09")).toEqual({ start: TODAY, end: "2026-12-09" });
    });
  });

  describe("when the range ends past the page's last day", () => {
    it("should end it on the last day, a year after today", () => {
      expect(read("from=2027-12-01&to=2028-03-01")).toEqual({ start: "2027-12-01", end: "2027-12-07" });
    });
  });

  describe("when the range or one of its dates is invalid", () => {
    it.each([
      ["no range", ""],
      ["only a start", "from=2026-12-10"],
      ["only an end", "to=2026-12-10"],
      ["an impossible date", "from=2027-02-30&to=2027-03-02"],
      ["a date with a time", "from=2026-12-10T00:00&to=2026-12-12"],
      ["a non-padded date", "from=2026-12-8&to=2026-12-12"],
      ["words", "from=today&to=tomorrow"],
      ["a start after the end", "from=2026-12-12&to=2026-12-10"],
      ["a range already over", "from=2026-11-01&to=2026-12-06"],
      ["a range entirely past the last day", "from=2027-12-08&to=2027-12-10"],
    ])("should ignore %s", (_name, query) => {
      expect(read(query)).toBeNull();
    });
  });
});

describe("dayBounds", () => {
  describe("when there is a range", () => {
    it("should bound the pager to its days, counted from today", () => {
      expect(dayBounds({ start: "2026-12-09", end: "2026-12-12" }, TODAY)).toEqual({ min: 2, max: 5 });
    });
  });

  describe("when there is none", () => {
    it("should offer the page's whole year", () => {
      expect(dayBounds(null, TODAY)).toEqual({ min: 0, max: 365 });
    });
  });

  describe("when the range crosses a daylight-saving change", () => {
    it("should still count whole days", () => {
      expect(dayBounds({ start: "2027-03-27", end: "2027-03-29" }, "2027-03-20")).toEqual({ min: 7, max: 9 });
    });
  });
});

describe("calendarBound", () => {
  // 23:30 UTC on 2026-12-07: already the 8th east of UTC+1, still the 7th in UTC and west of it.
  const NOW = Date.parse("2026-12-07T23:30:00Z");
  const bound = (query: string) => calendarBound(new URLSearchParams(query), NOW);

  describe("when the range ends on UTC's today or yesterday, still a today in some zone", () => {
    it("should bound the read past that day, not fall back to the capped undated calendar", () => {
      expect(bound("from=2026-12-07&to=2026-12-07")).toBe("2026-12-09T00:00:00.000Z");
      expect(bound("from=2026-12-01&to=2026-12-06")).toBe("2026-12-08T00:00:00.000Z");
    });
  });

  describe("when the range ended before any zone's today", () => {
    it("should read the undated calendar", () => {
      expect(bound("from=2026-12-01&to=2026-12-05")).toBeUndefined();
    });
  });

  describe("when the range ends on UTC's tomorrow", () => {
    it("should bound the read past that day in every zone", () => {
      expect(bound("from=2026-12-08&to=2026-12-08")).toBe("2026-12-10T00:00:00.000Z");
    });
  });

  describe("when the range ends past the last day any zone offers", () => {
    it("should cap it at UTC's tomorrow plus the page's year, the last day of the zone furthest ahead", () => {
      expect(bound("from=2026-12-10&to=2099-01-01")).toBe(rangeUpperBound({ start: "2026-12-10", end: "2027-12-08" }));
    });
  });

  describe("when there is no valid range", () => {
    it("should read the undated calendar", () => {
      expect(bound("")).toBeUndefined();
      expect(bound("from=2026-12-20&to=2026-12-10")).toBeUndefined();
      expect(bound("from=2026-12-10")).toBeUndefined();
      expect(bound("from=2026-02-30&to=2026-03-02")).toBeUndefined();
      expect(bound("from=2027-12-10&to=2027-12-12")).toBeUndefined();
    });
  });
});

describe("rangeUpperBound", () => {
  describe("when a range ends on a date", () => {
    it("should bound the read two days later at UTC midnight, past that date in every zone", () => {
      expect(rangeUpperBound({ start: "2026-12-30", end: "2026-12-31" })).toBe("2027-01-02T00:00:00.000Z");
    });
  });
});

describe("when a range's days are bucketed", () => {
  // 2099-06-01 12:00 UTC; the range is 06-03 to 06-04.
  const NOW = Date.parse("2099-06-01T12:00:00Z");
  const today = dayKey(NOW, "UTC");
  const range = readDateRange(new URLSearchParams("from=2099-06-03&to=2099-06-04"), today)!;
  const bounds = dayBounds(range, today);
  const days = visibleDays(NOW, "UTC", bounds.min, bounds.max - bounds.min + 1).map(({ key }) => key);
  const ids = (events: Parameters<typeof bucketByDay>[0], zone: "UTC" | "America/New_York" = "UTC") =>
    bucketByDay(events, days, NOW, zone).map((day) => day.map(({ event, start }) => `${event.id}@${start.slice(11, 16)}`));

  it("should show exactly the range's days", () => {
    expect(days).toEqual(["2099-06-03", "2099-06-04"]);
  });

  describe("and a recurring event's next occurrence is before the range", () => {
    it("should show its later occurrences on their days and nothing outside the range", () => {
      const daily = eventRecord({
        id: "daily",
        recurrent: true,
        next_start_at: "2099-06-01T18:00:00Z",
        recurrent_dates: ["2099-06-01T18:00:00Z", "2099-06-02T18:00:00Z", "2099-06-03T18:00:00Z", "2099-06-04T18:00:00Z", "2099-06-05T18:00:00Z"],
      });
      expect(ids([daily])).toEqual([["daily@18:00"], ["daily@18:00"]]);
    });
  });

  describe("and a recurring event has more future dates than the record carries", () => {
    it("should show only the dates the record lists, as the API projects at most ten", () => {
      const daily = eventRecord({ id: "far", recurrent: true, recurrent_dates: ["2099-06-03T18:00:00Z"] });
      expect(ids([daily])).toEqual([["far@18:00"], []]);
    });
  });

  describe("and an event crosses midnight into the range's first day", () => {
    it("should stay on its start day, outside the range", () => {
      const late = eventRecord({
        id: "late",
        start_at: "2099-06-02T23:00:00Z",
        next_start_at: "2099-06-02T23:00:00Z",
        finish_at: "2099-06-03T02:00:00Z",
        next_finish_at: "2099-06-03T02:00:00Z",
        duration: 3 * 3_600_000,
      });
      expect(ids([late])).toEqual([[], []]);
    });
  });

  describe("and an event starts on the range's last day late in the viewer's evening", () => {
    it("should count the viewer's calendar day, not the UTC one", () => {
      // 06-05 02:00 UTC is 06-04 22:00 in New York: inside the range there, outside it in UTC.
      const evening = eventRecord({
        id: "evening",
        start_at: "2099-06-05T02:00:00Z",
        next_start_at: "2099-06-05T02:00:00Z",
        finish_at: "2099-06-05T03:00:00Z",
        next_finish_at: "2099-06-05T03:00:00Z",
        duration: 3_600_000,
      });
      expect(ids([evening])).toEqual([[], []]);
      expect(ids([evening], "America/New_York")).toEqual([[], ["evening@02:00"]]);
    });
  });

  describe("and no event falls in the range", () => {
    it("should leave every day empty", () => {
      expect(ids([eventRecord({ id: "before" })])).toEqual([[], []]);
    });
  });
});

describe("when the pager moves the starting date", () => {
  const at = (date: string, now = Date.parse(TODAY)) => calendarBound(new URLSearchParams({ date }), now);
  // Blocks are 14 days from 1970-01-01: December 3 to 16, 2026 is one, so rows ending on the 12th to 16th share it.
  it("should keep the same calendar read inside one block and move it when the row leaves the block", () => {
    expect(at(addDays(TODAY, 1))).toBe(at(addDays(TODAY, 5)));
    expect(at(addDays(TODAY, 6))).not.toBe(at(addDays(TODAY, 5)));
  });

  it("should keep the same read when UTC's day changes under an idle viewer", () => {
    expect(at(addDays(TODAY, 3), Date.parse(`${TODAY}T23:59:00Z`))).toBe(at(addDays(TODAY, 3), Date.parse(`${addDays(TODAY, 1)}T00:01:00Z`)));
  });

  it("should stay on the dated read when it steps back to today", () => {
    expect(withPagedDate(new URLSearchParams("date=2026-12-08"), TODAY, TODAY).toString()).toBe(`date=${TODAY}`);
  });
});

describe("when a single starting date is selected", () => {
  it("should replace legacy pagination and range and keep unrelated parameters", () => {
    const params = new URLSearchParams("day=3&from=2026-12-10&to=2026-12-13&id=e1");
    const next = withStartDate(params, "2026-12-31", TODAY);
    expect(next.toString()).toBe("id=e1&date=2026-12-31");
    expect(withStartDate(next, TODAY, TODAY).toString()).toBe("id=e1");
    expect(readStartDate(next, TODAY)).toBe("2026-12-31");
    // The read reaches past the 31st's widest row, which ends on January 4.
    expect(calendarBound(next, Date.parse(TODAY))! >= rangeUpperBound({ start: "2026-12-31", end: "2027-01-04" })).toBe(true);
  });

  it.each(["", "yesterday", "2026-12-06", "2027-02-30", "2027-12-08"])("should ignore an unavailable starting date %s", (date) => {
    expect(readStartDate(new URLSearchParams({ date }), TODAY)).toBeNull();
  });
});
