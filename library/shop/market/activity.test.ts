import { describe, expect, it } from "vitest";

import { BOOK } from "../payment/fixtures";
import type { PurchaseRecord } from "../credits/credits";
import { foldOrderLines, groupPurchases, purchaseOrderPill } from "../credits/purchases";
import { buildActivityFeed, filterActivity, type SaleRecord } from "./activity";

const rec = (over: Partial<PurchaseRecord>): PurchaseRecord => ({
  id: "r",
  tradeId: null,
  contractAddress: BOOK.collection,
  itemId: "7",
  registeredName: null,
  usdCents: 120,
  credits: 12,
  status: "SETTLED",
  createdAt: 1_000_000,
  manaSettledWei: null,
  txHash: null,
  submittedTxHash: null,
  ...over,
});

const sale = (over: Partial<SaleRecord>): SaleRecord => ({
  id: "s",
  buyer: BOOK.buyer,
  seller: BOOK.reseller,
  contractAddress: BOOK.collection,
  tokenId: "42",
  itemId: null,
  manaWei: "2300000000000000000",
  createdAt: 2_000_000,
  txHash: "0xsale",
  category: "wearable",
  chainId: 137,
  ...over,
});

describe("purchase history folded into orders", () => {
  it("one card per settlement transaction; hashless lines fold by time and status", () => {
    const orders = groupPurchases([
      rec({ id: "a", txHash: "0xT", createdAt: 10 }),
      rec({ id: "b", txHash: "0xT", createdAt: 11 }),
      rec({ id: "c", status: "PENDING", createdAt: 100_000 }),
      rec({ id: "d", status: "PENDING", createdAt: 105_000 }),
      rec({ id: "e", status: "EXPIRED", createdAt: 108_000 }),
    ]);
    expect(orders.map((o) => [o.id, o.status, o.lines.length])).toEqual([
      ["e", "EXPIRED", 1],
      ["c", "PENDING", 2],
      ["0xT", "SETTLED", 2],
    ]);
    expect(purchaseOrderPill("EXPIRED")).toBe("FAILED");
    expect(foldOrderLines(orders[2]!.lines)).toEqual([expect.objectContaining({ quantity: 2, credits: 24 })]);
  });

  it("the feed keeps an EXPIRED purchase only when it was submitted, drops dead pack orders, and never double-counts a credits settlement", () => {
    const feed = buildActivityFeed({
      purchases: [rec({ id: "shown", status: "EXPIRED", submittedTxHash: "0xs", createdAt: 5 }), rec({ id: "noise", status: "EXPIRED", createdAt: 6 }), rec({ id: "ok", txHash: "0xdup", createdAt: 7 })],
      sales: [sale({ id: "sold", createdAt: 9 })],
      creditOrders: [
        { id: "paid", credits: 100, usdCents: 1199, status: "credited", createdAt: 8 },
        { id: "dead", credits: 40, usdCents: 599, status: "abandoned", createdAt: 3 },
        { id: "open", credits: 40, usdCents: 599, status: "initiated", createdAt: 4 },
      ],
      manaPurchases: [sale({ id: "via-credits", txHash: "0xDUP", createdAt: 7 }), sale({ id: "mana", txHash: "0xmana", createdAt: 2 })],
    });
    expect(feed.map((e) => e.id)).toEqual(["sale:sold", "credit:paid", "purchase:0xdup", "purchase:shown", "credit:open", "mana-purchase:mana"]);
    expect(filterActivity(feed, "sales").map((e) => e.kind)).toEqual(["sale"]);
    expect(filterActivity(feed, "purchases").some((e) => e.kind === "sale")).toBe(false);
  });
});
