import { describe, expect, it } from "vitest";

import { itemsFilterDefaults, itemsGrid, itemsPageIndex, itemsPageRequest, itemsQuery } from "./itemsGrid";
import { readUrlFilters } from "./urlFilters";

describe("itemsGrid", () => {
  it("keeps the first page cache key and starts later pages at an exact offset", () => {
    const key = ["shop-items", { sortBy: "newest" }];
    expect(itemsPageRequest(key, itemsPageIndex(new URLSearchParams("page=1")))).toEqual({ key, skip: 0 });
    expect(itemsPageRequest(key, itemsPageIndex(new URLSearchParams("page=3")))).toEqual({ key: [...key, 96], skip: 96 });
  });

  it("defaults invalid or unsafe page numbers to the first page", () => {
    for (const value of ["0", "-1", "1.2", "1e2", "abc", "9007199254740992"]) {
      expect(itemsPageIndex(new URLSearchParams({ page: value })), value).toBe(0);
    }
  });

  it("restores a search from a shared URL with empty list entries and an unknown sort", () => {
    const params = new URLSearchParams("q=+Hat+&rarities=rare,,epic,&smart=1&sort=unknown&from=shared");
    const { rawQuery, q } = itemsQuery(params);
    expect(rawQuery).toBe("Hat");
    const defaults = itemsFilterDefaults(q, false);
    const filters = readUrlFilters(params, defaults);
    expect(filters.rarities).toEqual(["rare", "epic"]);
    expect(filters).not.toHaveProperty("from");
    expect(itemsGrid(filters, q, false).key).toEqual(["catalog-items", expect.objectContaining({
      search: "hat", rarities: ["rare", "epic"], isWearableSmart: undefined, sortBy: "relevance",
    })]);
    expect(defaults.rarities).toEqual([]);
  });

  it("keeps the price range on every status that has prices, not only on the on-sale grid", () => {
    for (const status of ["on_sale", "all"]) {
      const { key } = itemsGrid({ ...itemsFilterDefaults("", false), status, priceMin: "5", priceMax: "20" }, "", false);
      expect(key?.[1], status).toMatchObject({ minPriceCredits: 5, maxPriceCredits: 20 });
    }
    // Nothing not for sale has a price: a range there would empty the grid.
    const { key } = itemsGrid({ ...itemsFilterDefaults("", false), status: "not_for_sale", priceMin: "5", priceMax: "20" }, "", false);
    expect(key?.[1]).toMatchObject({ minPriceCredits: undefined, maxPriceCredits: undefined });
  });

  it("asks for items not on sale when the status says so", () => {
    const { key, isUnified } = itemsGrid({ ...itemsFilterDefaults("", false), status: "not_for_sale" }, "", false);
    expect(isUnified).toBe(false);
    expect(key).toEqual(["catalog-items", expect.objectContaining({ isOnSale: false })]);
  });

  it("reads Deals from the listings feed whatever the status, as a search defaults to All", () => {
    const { key, isUnified } = itemsGrid({ ...itemsFilterDefaults("hat", true), deals: true }, "hat", true);
    expect(isUnified).toBe(true);
    expect(key).toEqual(["shop-items", expect.objectContaining({ discounted: true, onSale: true, search: "hat" })]);
  });

  it("selects nothing for Deals with Not for Sale, since every deal is on sale", () => {
    const { key } = itemsGrid({ ...itemsFilterDefaults("", true), deals: true, status: "not_for_sale" }, "", true);
    expect(key).toBeNull();
  });

  it("keys a page by the creator-sales rollout, so a page read before the switch is not the answer after it", () => {
    for (const status of ["all", "on_sale"]) {
      const filters = { ...itemsFilterDefaults("hat", false), status };
      const off = itemsGrid(filters, "hat", false).key;
      const on = itemsGrid(filters, "hat", true).key;
      expect(off?.[0], status).toBe(on?.[0]);
      expect(off, status).not.toEqual(on);
      expect(on?.[1], status).toMatchObject({ creatorSales: true });
    }
  });

  it("leaves Deals off the read while creator sales are off", () => {
    const { key, isUnified } = itemsGrid({ ...itemsFilterDefaults("hat", false), deals: true }, "hat", false);
    expect(isUnified).toBe(false);
    expect(key?.[0]).toBe("catalog-items");
  });

  it("without the Marketplace a ?listingType= selects nothing and the read asks for primary sales", () => {
    const resale = { ...itemsFilterDefaults("", false), status: "on_sale", listingType: "secondary" };
    const off = itemsGrid(resale, "", false);
    expect(off.listingType).toBeUndefined();
    expect(off.key?.[1]).toMatchObject({ listingType: "primary" });
    const on = itemsGrid(resale, "", false, { marketplace: true });
    expect(on.listingType).toBe("secondary");
    expect(on.key?.[1]).toMatchObject({ listingType: "secondary" });
  });

  it("asks the listings feed for a page's single items beside its contracts, and for them alone when it has no contracts", () => {
    const onSale = { ...itemsFilterDefaults("", false), status: "on_sale" };
    const both = itemsGrid(onSale, "", false, { contracts: ["0xc1"], itemIds: ["0xc2-7"], lockStatus: "on_sale" });
    expect(both.key).toEqual(["shop-items", expect.objectContaining({ contractAddresses: ["0xc1"], itemIds: ["0xc2-7"] })]);
    const single = itemsGrid(onSale, "", false, { contracts: [], itemIds: ["0xc2-7"], lockStatus: "on_sale" });
    expect(single.key).toEqual(["shop-items", expect.objectContaining({ contractAddresses: undefined, itemIds: ["0xc2-7"] })]);
    expect(itemsGrid(onSale, "", false, { contracts: [], itemIds: [], lockStatus: "on_sale" }).key).toBeNull();
    expect(itemsGrid(onSale, "", false).key?.[1]).toMatchObject({ itemIds: undefined });
  });
});
