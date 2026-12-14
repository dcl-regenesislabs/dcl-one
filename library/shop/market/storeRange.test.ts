import { describe, expect, it } from "vitest";
import { bucketStarts, bucketUnit, comparisonRange, resolveRange, seriesOf } from "./storeRange";
import type { SaleRow } from "./sales";

const DAY = 86_400_000;
const NOW = new Date(2026, 11, 4, 15, 30).getTime();
const day = (y: number, m: number, d: number) => new Date(y, m, d).getTime();

function sale(at: number, priceMana = 1): SaleRow {
  return { id: String(at), itemId: "1", contractAddress: "0xc", buyer: "0xb", seller: "0xs", price: String(BigInt(priceMana) * 10n ** 18n), timestamp: at, type: "mint", network: "MATIC", tokenId: null };
}

describe("resolveRange", () => {
  describe("when the period is a preset of days", () => {
    it("should cover that many calendar days ending at the close of today", () => {
      const range = resolveRange({ key: "7d" }, NOW);
      expect(range.from).toBe(day(2026, 10, 28));
      expect(range.to).toBe(day(2026, 11, 5) - 1);
      expect(range.days).toBe(7);
    });
  });

  describe("when the period is this year", () => {
    it("should start on the first of January", () => {
      expect(resolveRange({ key: "year" }, NOW).from).toBe(day(2026, 0, 1));
    });
  });

  describe("when the period is all time", () => {
    it("should have no start and no length", () => {
      expect(resolveRange({ key: "all" }, NOW)).toEqual({ from: undefined, to: day(2026, 11, 5) - 1, days: null });
    });
  });

  describe("when a custom range runs past today", () => {
    it("should end at the close of today", () => {
      const range = resolveRange({ key: "custom", from: day(2026, 10, 1), to: day(2027, 0, 1) }, NOW);
      expect(range.from).toBe(day(2026, 10, 1));
      expect(range.to).toBe(day(2026, 11, 5) - 1);
    });
  });
});

describe("comparisonRange", () => {
  const range = resolveRange({ key: "30d" }, NOW);

  describe("when it compares against the previous period", () => {
    it("should be the same number of days right before it", () => {
      const before = comparisonRange(range, "previous")!;
      expect(before.to).toBe(range.from! - 1);
      expect(Math.round((before.to + 1 - before.from) / DAY)).toBe(30);
    });
  });

  describe("when it compares against a year earlier", () => {
    it("should be the same days one year back", () => {
      expect(new Date(comparisonRange(range, "year")!.from).getFullYear()).toBe(2025);
    });
  });

  describe("when the period is all time or the comparison is off", () => {
    it("should have nothing to compare against", () => {
      expect(comparisonRange(resolveRange({ key: "all" }, NOW), "previous")).toBeNull();
      expect(comparisonRange(range, "none")).toBeNull();
    });
  });
});

describe("the chart's buckets", () => {
  describe("when the span is up to two months", () => {
    it("should draw one point a day", () => {
      expect(bucketUnit(0, 30 * DAY)).toBe("day");
      expect(bucketUnit(0, 200 * DAY)).toBe("week");
      expect(bucketUnit(0, 800 * DAY)).toBe("month");
    });
  });

  describe("when sales are summed per bucket", () => {
    it("should count each sale in the last bucket starting at or before it and leave out the ones outside", () => {
      const from = day(2026, 11, 1);
      const to = day(2026, 11, 4) - 1;
      const starts = bucketStarts(from, to, "day");
      expect(starts).toHaveLength(3);
      const series = seriesOf([sale(from + 1000, 2), sale(from + DAY + 5, 3), sale(from + DAY + 6), sale(from - 1), sale(to + 1)], starts, to);
      expect(series.map((p) => p.sales)).toEqual([1, 2, 0]);
      expect(series[1]!.earnedWei).toBe(4n * 10n ** 18n);
    });
  });
});
