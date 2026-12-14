// @vitest-environment jsdom
import "../test-setup";
import { describe, expect, it, vi } from "vitest";

import { DEFAULT_LAND_FILTERS, type LandFilters } from "@shop/land/api";
import { LAND_CHIP_RESET, landChips } from "./landChips";

const filters = (patch: Partial<LandFilters>): LandFilters => ({ ...DEFAULT_LAND_FILTERS, status: "all", ...patch });

describe("landChips", () => {
  it("shows no chip for the default filters", () => {
    expect(landChips(filters({}), vi.fn())).toEqual([]);
  });

  it("names each active filter, the price per day for rentals and the plaza range", () => {
    const labels = landChips(
      filters({ status: "rent", category: "estate", minPrice: "5", maxPrice: "2000", rentalDays: [7], minEstateSize: "2", adjacentToRoad: true, minDistanceToPlaza: "1", maxDistanceToPlaza: "10" }),
      vi.fn(),
    ).map((c) => c.label);
    expect(labels).toEqual(["Available to rent", "Estates", "5 to 2,000 MANA per day", "7 days", "Estate size: from 2 parcels", "Adjacent to road", "1 to 10 parcels from a plaza"]);
  });

  it("words a single bound: from, up to, at least", () => {
    const labels = landChips(filters({ minPrice: "100", maxEstateSize: "10", minDistanceToPlaza: "3" }), vi.fn()).map((c) => c.label);
    expect(labels).toEqual(["From 100 MANA", "Estate size: up to 10 parcels", "At least 3 parcels from a plaza"]);
  });

  it("says parcel for a single bound of exactly 1", () => {
    const labels = landChips(filters({ minDistanceToPlaza: "1", maxEstateSize: "1" }), vi.fn()).map((c) => c.label);
    expect(labels).toEqual(["Estate size: up to 1 parcel", "At least 1 parcel from a plaza"]);
  });

  it("gives Not for Sale no price chip, and Parcels no estate size chip", () => {
    const labels = landChips(filters({ status: "unlisted", category: "parcel", minPrice: "5", minEstateSize: "2" }), vi.fn()).map((c) => c.label);
    expect(labels).toEqual(["Not for sale", "Parcels"]);
  });

  it("removes only its own filter", () => {
    const remove = vi.fn();
    const chips = landChips(filters({ status: "rent", rentalDays: [7, 30], minPrice: "5" }), remove);
    chips.find((c) => c.label === "30 days")!.onRemove();
    expect(remove).toHaveBeenLastCalledWith({ rentalDays: [7] });
    chips.find((c) => c.key === "price")!.onRemove();
    expect(remove).toHaveBeenLastCalledWith({ minPrice: "", maxPrice: "" });
  });

  it("resets every chip's filter on Clear all, and nothing of the query's context", () => {
    expect(Object.keys(LAND_CHIP_RESET).sort()).toEqual(
      ["adjacentToRoad", "category", "maxDistanceToPlaza", "maxEstateSize", "maxPrice", "minDistanceToPlaza", "minEstateSize", "minPrice", "rentalDays", "status"].sort(),
    );
  });
});
