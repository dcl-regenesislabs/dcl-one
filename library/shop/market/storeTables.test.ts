import { describe, expect, it } from "vitest";
import { formatUsd, usdBy, usdOfSale } from "./manaUsd";
import { nextSort, sortRows } from "./tableSort";
import { fetchPublicCatalogue, oneNetworkPerContract, withMissingCollections } from "./storeCatalogue";
import type { ShopClient } from "../api/shop";
import type { SaleRow } from "./sales";

const MANA = 10n ** 18n;
const at = Date.UTC(2026, 11, 3, 12);

function sale(buyer: string, mana: bigint, timestamp = at): SaleRow {
  return { id: `${buyer}-${timestamp}`, itemId: "1", contractAddress: "0xc", buyer, seller: "0xs", price: String(mana * MANA), timestamp, type: "mint", network: "MATIC", tokenId: null };
}

describe("nextSort", () => {
  describe("when the header clicked is the column already sorted", () => {
    it("should flip its direction", () => {
      expect(nextSort({ key: "sold", dir: "desc" }, "sold", "desc")).toEqual({ key: "sold", dir: "asc" });
    });
  });

  describe("when the header clicked is another column", () => {
    it("should start that column at its own first direction", () => {
      expect(nextSort({ key: "sold", dir: "desc" }, "name", "asc")).toEqual({ key: "name", dir: "asc" });
    });
  });
});

describe("sortRows", () => {
  describe("when some rows have no value", () => {
    it("should put them last in either direction and keep ties in order", () => {
      const rows = [{ v: 2 }, { v: null }, { v: 5 }, { v: 2 }];
      expect(sortRows(rows, (r) => r.v, "asc")).toEqual([rows[0], rows[3], rows[2], rows[1]]);
      expect(sortRows(rows, (r) => r.v, "desc")).toEqual([rows[2], rows[0], rows[3], rows[1]]);
    });
  });
});

describe("MANA in dollars", () => {
  const book = new Map([["2026-12-03", 0.1]]);

  describe("when a sale's day has a rate", () => {
    it("should price it at that day's close", () => {
      expect(usdOfSale(sale("0xa", 50n), book)).toBeCloseTo(5);
    });
  });

  describe("when a sale's day has no rate", () => {
    it("should leave it unpriced rather than at zero", () => {
      expect(usdOfSale(sale("0xa", 50n, at + 86_400_000), book)).toBeNull();
      const { totals, unpriced } = usdBy([sale("0xa", 10n), sale("0xa", 20n), sale("0xb", 5n, at + 86_400_000)], book, (r) => r.buyer);
      expect(totals.get("0xa")).toBeCloseTo(3);
      expect(unpriced).toBe(1);
    });
  });

  describe("when a figure is written", () => {
    it("should keep cents under a hundred dollars and round above", () => {
      expect(formatUsd(3.5, "en-US")).toBe("3.50");
      expect(formatUsd(1234.56, "en-US")).toBe("1,235");
    });
  });
});

describe("withMissingCollections", () => {
  const item = (contractAddress: string, id: string) => ({ id, collectionId: "", collectionName: "", contractAddress, blockchainItemId: "1", name: id, category: "upper_body", rarity: "rare", thumbnail: "", type: "wearable" as const, isPublished: true, isApproved: true, totalSupply: 1, maxSupply: 5000, remainingSupply: 4999, minters: [] });

  describe("when the public feeds carry a collection the Builder also returned", () => {
    it("should keep the Builder's rows and add only the collections it left out", () => {
      const builder = [item("0xAA", "builder")];
      const merged = withMissingCollections(builder, [item("0xaa", "public-dup"), item("0xbb", "public-new")]);
      expect(merged.map((i) => i.id)).toEqual(["builder", "public-new"]);
    });
  });
});

describe("fetchPublicCatalogue", () => {
  describe("when the read is cancelled while a full page is in flight", () => {
    it("should stop before asking for the next page", async () => {
      const pages: number[] = [];
      let release!: () => void;
      const held = new Promise<void>((resolve) => (release = resolve));
      const client = {
        market: { collections: async () => ({ data: [] }) },
        catalog: {
          items: async (query: { skip: number }) => {
            pages.push(query.skip);
            if (query.skip === 0) await held;
            return { data: Array.from({ length: 100 }, (_, i) => ({ id: String(i), name: "A", contractAddress: "0xc", itemId: String(i), category: "upper_body" })) };
          },
        },
      } as unknown as ShopClient;
      const controller = new AbortController();
      const read = fetchPublicCatalogue("0xA", client, controller.signal);
      controller.abort();
      release();
      await expect(read).rejects.toThrow();
      expect(pages).toEqual([0]);
    });
  });
});

describe("oneNetworkPerContract", () => {
  describe("when a contract comes back on two networks", () => {
    it("should keep the lowest chain id's rows, whatever order they came in", () => {
      const ethereum = { contractAddress: "0xAA", chainId: 1, id: "eth" };
      const polygon = { contractAddress: "0xaa", chainId: 137, id: "pol" };
      const other = { contractAddress: "0xbb", network: "MATIC", id: "other" };
      expect(oneNetworkPerContract([ethereum, polygon, other]).map((r) => r.id)).toEqual(["eth", "other"]);
      expect(oneNetworkPerContract([polygon, other, ethereum]).map((r) => r.id)).toEqual(["other", "eth"]);
    });
  });
});

describe("fetchPublicCatalogue when the collection names fail first", () => {
  it("should ask for no further item page", async () => {
    const pages: number[] = [];
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    const client = {
      market: {
        collections: async () => {
          throw new Error("503");
        },
      },
      catalog: {
        items: async (query: { skip: number }) => {
          pages.push(query.skip);
          if (query.skip === 0) await held;
          return { data: Array.from({ length: 100 }, (_, i) => ({ id: String(i), name: "A", contractAddress: "0xc", itemId: String(i), category: "upper_body" })) };
        },
      },
    } as unknown as ShopClient;
    const read = fetchPublicCatalogue("0xA", client);
    await expect(read).rejects.toThrow("503");
    release();
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(pages).toEqual([0]);
  });
});

describe("fetchPublicCatalogue names", () => {
  const twin = "0xbb";
  const clientWith = (names: object[], items: object[]) =>
    ({
      market: { collections: async () => ({ data: names }) },
      catalog: { items: async () => ({ data: items }) },
    }) as unknown as ShopClient;
  const item = (chainId: number) => ({ id: `i${chainId}`, name: `item ${chainId}`, contractAddress: twin, itemId: "1", chainId, category: "upper_body" });

  describe("when the name feed only has the other network's collection", () => {
    it("should fall back to the item's own name rather than borrow it", async () => {
      const read = await fetchPublicCatalogue("0xa", clientWith([{ contractAddress: twin, name: "Polygon capsule", chainId: 137 }], [item(1), item(137)]));
      expect(read.map((i) => [i.name, i.collectionName])).toEqual([["item 1", "item 1"]]);
    });
  });

  describe("when the name feed carries both networks", () => {
    it("should use the name of the network the items show", async () => {
      const read = await fetchPublicCatalogue(
        "0xa",
        clientWith(
          [
            { contractAddress: twin, name: "Ethereum capsule", chainId: 1 },
            { contractAddress: twin, name: "Polygon capsule", chainId: 137 },
          ],
          [item(137)],
        ),
      );
      expect(read.map((i) => i.collectionName)).toEqual(["Polygon capsule"]);
    });
  });
});
