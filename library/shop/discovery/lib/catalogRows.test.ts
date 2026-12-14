import { describe, expect, it } from "vitest";

import type { ShopClient } from "../../api/shop";
import { fetchCatalogByIds as fetchFavoritesByIds } from "../../market/lib/catalog";
import { fetchCatalogByIds } from "../api";
import { catalogRowsByIds } from "./catalogRows";

/** A catalogue that answers every ID with a row on each network, and keeps what each read asked for. */
function twoNetworkCatalog() {
  const reads: { first: number; id: string[] }[] = [];
  const client = {
    catalog: {
      items: async (query: { first: number; id: string[] }) => {
        reads.push(query);
        const rows = query.id.flatMap((id) => [
          { id, chainId: 137 },
          { id, chainId: 1 },
        ]);
        return { data: rows.slice(0, query.first) };
      },
    },
  } as unknown as ShopClient;
  return { client, reads };
}

describe("catalogue rows by ID", () => {
  it("has room for a row on each network of every ID it reads", async () => {
    const { client, reads } = twoNetworkCatalog();
    const ids = Array.from({ length: 51 }, (_, i) => `0xabc-${i}`);
    const rows = await catalogRowsByIds<{ id: string; chainId: number }>(client, ids);
    expect(reads.map((r) => [r.id.length, r.first])).toEqual([
      [50, 100],
      [1, 2],
    ]);
    // Both networks' rows of every ID, the last one included.
    expect(rows).toHaveLength(102);
    expect(rows.filter((r) => r.id === "0xabc-50").map((r) => r.chainId)).toEqual([137, 1]);
  });
});

describe("one item per ID", () => {
  // The catalogue lists an ID's Ethereum row before its Polygon row, as it did when the read took one row per ID.
  const row = (id: string, chainId: number) => {
    const [contractAddress, itemId] = id.split("-") as [string, string];
    return { id, contractAddress, itemId, chainId, network: chainId === 1 ? "ETHEREUM" : "MATIC", name: `${id}@${chainId}`, category: "wearable", available: 1, isOnSale: true, price: "0", priceCredits: 1 };
  };
  const catalogue = (rows: Record<string, unknown>[]) =>
    ({ catalog: { items: async (query: { id: string[] }) => ({ data: rows.filter((r) => query.id.includes(r.id as string)) }) } }) as unknown as ShopClient;
  const both = (id: string) => [row(id, 1), row(id, 137)];

  it("keeps the first row the catalogue lists for an ID, read alone or in a batch", async () => {
    const client = catalogue([...both("0xaaa-1"), ...both("0xbbb-2")]);
    const opts = { client, creatorSales: () => false };
    expect((await fetchCatalogByIds(["0xaaa-1"], opts)).map((i) => i.chainId)).toEqual([1]);
    expect((await fetchCatalogByIds(["0xbbb-2", "0xaaa-1"], opts)).map((i) => [i.id, i.chainId])).toEqual([["0xbbb-2", 1], ["0xaaa-1", 1]]);
    expect((await fetchFavoritesByIds(["0xaaa-1"], client)).map((i) => i.chainId)).toEqual([1]);
    expect((await fetchFavoritesByIds(["0xbbb-2", "0xaaa-1"], client)).map((i) => [i.key, i.chainId])).toEqual([["0xbbb-2", 1], ["0xaaa-1", 1]]);
  });
});
