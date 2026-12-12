import { describe, expect, it } from "vitest";
import { createShopClient } from "../api/shop";
import { CAMPAIGN_RAIL_SIZE, readActiveCampaign, readCampaignRail } from "./campaign";

const C = "0x00000000000000000000000000000000000000c1";
const D = "0x00000000000000000000000000000000000000d2";
const row = (contract: string, itemId: string) => ({ contractAddress: contract, itemId, id: `${contract}-${itemId}`, name: `${contract}-${itemId}`, category: "wearable", rarity: "epic", network: "MATIC", chainId: 137 });

function client(answers: Record<string, unknown>) {
  const asked: string[] = [];
  const api = createShopClient({
    base: "http://node.test",
    mode: "canonical",
    signer: null,
    transport: async (req) => {
      const url = new URL(req.url);
      asked.push(url.pathname + url.search);
      const body = answers[url.pathname.replace("/shop-api", "")];
      return { status: body === undefined ? 404 : 200, body: JSON.stringify(body ?? {}) };
    },
  });
  return { asked, opts: { client: api, creatorSales: () => false } };
}

describe("the campaign reads", () => {
  it("reads the active campaign, null when none runs", async () => {
    expect(await readActiveCampaign(client({ "/v1/campaigns/active": { ok: true, data: null } }).opts)).toBeNull();
  });

  it("leads the rail with the single items, then the collections' newest, each item once and at most a rail", async () => {
    const newest = Array.from({ length: CAMPAIGN_RAIL_SIZE + 3 }, (_, i) => row(D, String(i)));
    const { asked, opts } = client({
      "/v3/catalog/items": { data: [row(C, "1"), row(D, "0")] },
      "/v3/catalog/unified": { data: newest, total: newest.length },
    });
    const rail = await readCampaignRail({ items: [{ network: "matic", contractAddress: C, itemId: "1" }, { network: "matic", contractAddress: D, itemId: "0" }], collections: [{ tag: "t", network: "matic", contractAddress: D }] }, opts);
    expect(rail.map((i) => i.id).slice(0, 3)).toEqual([`${C}-1`, `${D}-0`, `${D}-1`]);
    expect(rail).toHaveLength(CAMPAIGN_RAIL_SIZE);
    expect(new Set(rail.map((i) => i.id)).size).toBe(CAMPAIGN_RAIL_SIZE);
    expect(asked.some((u) => u.includes("/v3/catalog/unified") && u.includes(`contractAddress=${D}`))).toBe(true);
  });

  it("keeps the half of the rail that answered when the other read fails, and fails only when both do", async () => {
    const campaign = { items: [{ network: "matic", contractAddress: C, itemId: "1" }], collections: [{ tag: "t", network: "matic", contractAddress: D }] };
    const singleOnly = client({ "/v3/catalog/items": { data: [row(C, "1")] } });
    expect((await readCampaignRail(campaign, singleOnly.opts)).map((i) => i.id)).toEqual([`${C}-1`]);
    const newestOnly = client({ "/v3/catalog/unified": { data: [row(D, "0")], total: 1 } });
    expect((await readCampaignRail(campaign, newestOnly.opts)).map((i) => i.id)).toEqual([`${D}-0`]);
    await expect(readCampaignRail(campaign, client({}).opts)).rejects.toThrow();
  });

  it("reads only the single items a rail can show, with room for ones the catalogue no longer returns", async () => {
    const items = Array.from({ length: CAMPAIGN_RAIL_SIZE * 3 }, (_, i) => ({ network: "matic", contractAddress: C, itemId: String(i) }));
    const { asked, opts } = client({ "/v3/catalog/items": { data: items.map((i) => row(C, i.itemId)) } });
    const rail = await readCampaignRail({ items, collections: [] }, opts);
    expect(rail).toHaveLength(CAMPAIGN_RAIL_SIZE);
    const ids = asked.filter((u) => u.startsWith("/shop-api/v3/catalog/items")).flatMap((u) => new URL(u, "http://node.test").searchParams.getAll("id"));
    expect(ids).toEqual(items.slice(0, CAMPAIGN_RAIL_SIZE * 2).map((i) => `${C}-${i.itemId}`));
  });

  it("fills a curated item the catalogue no longer returns with a later curated one", async () => {
    const items = Array.from({ length: CAMPAIGN_RAIL_SIZE + 1 }, (_, i) => ({ network: "matic", contractAddress: C, itemId: String(i) }));
    const { opts } = client({ "/v3/catalog/items": { data: items.slice(1).map((i) => row(C, i.itemId)) } });
    const rail = await readCampaignRail({ items, collections: [] }, opts);
    expect(rail.map((i) => i.id)).toEqual(items.slice(1).map((i) => `${C}-${i.itemId}`));
  });

  it("reads nothing for a campaign that selects nothing", async () => {
    const { asked, opts } = client({});
    expect(await readCampaignRail({ items: [], collections: [] }, opts)).toEqual([]);
    expect(asked).toEqual([]);
  });
});
