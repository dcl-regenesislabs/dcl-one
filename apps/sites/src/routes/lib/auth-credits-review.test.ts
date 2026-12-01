import { describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";

import {
  acceptCall,
  BUYER,
  COLLECTION,
  COLLECTION_STORE,
  creditsTypedData,
  NOW_SECONDS,
  POLYGON_MANA,
  SELLER,
  storeBuyCall,
  trade,
  creditsCall,
} from "./auth-credits-fixtures";
import { creditsReview, fetchCollectionItem, type CreditsReviewDeps } from "./auth-credits-review";
import { POLYGON } from "./auth-relay-contracts";

const identity = { signer: BUYER } as AuthIdentity;
const SIGN = "eth_signTypedData_v4";

function deps(overrides: Partial<CreditsReviewDeps> = {}): CreditsReviewDeps {
  return {
    identity,
    isCollection: vi.fn(async (address: string) => address === COLLECTION),
    // The buyer and the seller are plain accounts; everything else has code.
    isWithoutCode: vi.fn(async (address: string) => address === BUYER || address === SELLER),
    charge: vi.fn(async () => ({ status: "found" as const, charge: { cents: 50, lines: 1, status: "pending" } })),
    rate: vi.fn(async () => ({ rate: 25_000_000n, decimals: 8 })),
    item: vi.fn(async () => ({ name: "Golden Helmet", imageUrl: "", rarity: "rare" })),
    now: () => NOW_SECONDS * 1000,
    ...overrides,
  };
}

const review = (typedData: unknown = creditsTypedData(), d = deps(), sender: string | null = BUYER) =>
  creditsReview(SIGN, [BUYER, typedData], sender, POLYGON, d);

const DEADLINE = BigInt(NOW_SECONDS + 600);
const found = (cents: number, lines = 1, status = "pending") =>
  vi.fn(async () => ({ status: "found" as const, charge: { cents, lines, status } }));

describe("creditsReview", () => {
  it("stands in for a purchase it vouched for whole: the item, the ledger's charge, the addresses without code", async () => {
    const d = deps();
    const result = await review(creditsTypedData(), d);
    expect(result).toMatchObject({
      kind: "screen",
      review: {
        pricing: { kind: "exact", credits: 5n },
        item: { name: "Golden Helmet" },
        chainId: POLYGON,
        purchase: { recipient: BUYER, seller: SELLER },
        // The seller has no code now: code could be deployed there first. The buyer's own account isn't asked about.
        callbackAddresses: [SELLER],
      },
    });
    expect(d.charge).toHaveBeenCalledWith(`0x${"5a".repeat(32)}`, identity);
    expect(d.isCollection).toHaveBeenCalledWith(COLLECTION, POLYGON);
  });

  it("asks whether the item's contract is a collection once, with the other counterparties", async () => {
    const d = deps();
    await review(creditsTypedData(), d);
    expect(d.isCollection).toHaveBeenCalledTimes(1);
    expect(d.isCollection).toHaveBeenCalledWith(COLLECTION, POLYGON);
  });

  it("still asks about an item contract without code, which the counterparty check lets through", async () => {
    const withoutCode = vi.fn(async (address: string) => [BUYER, SELLER, COLLECTION].includes(address));
    const d = deps({ isWithoutCode: withoutCode, isCollection: vi.fn(async () => false) });
    expect(await review(creditsTypedData(), d)).toEqual({ kind: "generic", expiresAt: DEADLINE, chainId: POLYGON });
    expect(d.isCollection).toHaveBeenCalledWith(COLLECTION, POLYGON);
  });

  it("states a MANA price's charge, checked at the live rate", async () => {
    // 10 MANA at $0.25: 25 credits, and a charge anywhere in [25, 26] credits is this item quoted a moment earlier.
    const mana = trade({ received: [{ assetType: 1n, contractAddress: POLYGON_MANA, value: 10n ** 19n, beneficiary: SELLER, extra: "0x" }] });
    const typedData = creditsTypedData(creditsCall({ externalCallData: acceptCall([mana]) }));
    expect(await review(typedData, deps({ charge: found(260) }))).toMatchObject({
      kind: "screen",
      review: { pricing: { kind: "converted", credits: 26n, manaWei: 10n ** 19n, rate: { rate: 25_000_000n, decimals: 8 } } },
    });
    expect(await review(typedData, deps({ charge: found(700) })), "a credit sized for another item").toMatchObject({
      kind: "refused",
      rejection: { kind: "charge_mismatch", code: -32602 },
    });
    expect(await review(typedData, deps({ rate: vi.fn(async () => Promise.reject(new Error("stale"))) }))).toEqual({
      kind: "generic",
      expiresAt: DEADLINE,
      chainId: POLYGON,
    });
  });

  it("names the item by its identifiers when the catalyst can't", async () => {
    expect(await review(creditsTypedData(), deps({ item: vi.fn(async () => Promise.reject(new Error("down"))) }))).toMatchObject({
      kind: "screen",
      review: { item: null, pricing: { credits: 5n } },
    });
  });

  it("covers a store purchase, which reaches no seller", async () => {
    // 1 MANA at $0.25 is 2.5 credits, charged as 3.
    const typedData = creditsTypedData(creditsCall({ target: COLLECTION_STORE, externalCallData: storeBuyCall() }));
    expect(await review(typedData, deps({ charge: found(30) }))).toMatchObject({
      kind: "screen",
      review: { purchase: { via: "collection_store" }, pricing: { kind: "converted", credits: 3n }, callbackAddresses: [] },
    });
  });

  it("refuses a purchase the ledger confirms debits something else", async () => {
    const cases: Array<[string, CreditsReviewDeps["charge"], string]> = [
      ["another amount", found(500), "debits another amount for this credit than this item's price"],
      ["other lines too", found(50, 2), "the credit pays for more than this item"],
      ["a credit no longer pending", found(50, 1, "settled"), "the credit is no longer pending"],
      ["no such credit", vi.fn(async () => ({ status: "not_found" as const })), "holds no such credit for this account"],
    ];
    for (const [what, charge, reason] of cases) {
      const result = await review(creditsTypedData(), deps({ charge }));
      expect(result, what).toMatchObject({ kind: "refused", rejection: { kind: "charge_mismatch", code: -32602 } });
      expect((result as { rejection: { message: string } }).rejection.message, what).toContain(reason);
    }
  });

  it("keeps the generic review, with the purchase's own deadline, whenever it can't vouch for it", async () => {
    const cases: Array<[string, Promise<unknown>]> = [
      ["no session of the buyer's", review(creditsTypedData(), deps({ identity: null }))],
      ["a ledger that didn't answer", review(creditsTypedData(), deps({ charge: vi.fn(async () => ({ status: "unavailable" as const })) }))],
      ["a seller whose code isn't Decentraland's", review(creditsTypedData(), deps({ isWithoutCode: vi.fn(async (a: string) => a === BUYER) }))],
      ["an item contract no factory deployed", review(creditsTypedData(), deps({ isCollection: vi.fn(async () => false) }))],
      [
        "a lookup that couldn't answer",
        review(creditsTypedData(), deps({ isCollection: vi.fn(async () => Promise.reject(new Error("down"))) })),
      ],
    ];
    for (const [what, result] of cases) {
      expect(await result, what).toEqual({ kind: "generic", expiresAt: DEADLINE, chainId: POLYGON });
    }
  });

  it("refuses on the ledger's word even when the price or the collection can't be checked", async () => {
    const mana = trade({ received: [{ assetType: 1n, contractAddress: POLYGON_MANA, value: 10n ** 19n, beneficiary: SELLER, extra: "0x" }] });
    const manaPurchase = creditsTypedData(creditsCall({ externalCallData: acceptCall([mana]) }));
    const noRate = { rate: vi.fn(async () => Promise.reject(new Error("stale"))) };
    const notFound = vi.fn(async () => ({ status: "not_found" as const }));
    const cases: Array<[string, unknown, CreditsReviewDeps, string]> = [
      ["no rate, and no such credit", manaPurchase, deps({ ...noRate, charge: notFound }), "holds no such credit for this account"],
      ["no rate, and a settled credit", manaPurchase, deps({ ...noRate, charge: found(260, 1, "settled") }), "is no longer pending"],
      ["no rate, and a credit for other lines too", manaPurchase, deps({ ...noRate, charge: found(260, 2) }), "pays for more than this item"],
      ["no rate, and a charge of no whole credit", manaPurchase, deps({ ...noRate, charge: found(255) }), "debits another amount"],
      ["an unconfirmed collection, and another amount", creditsTypedData(), deps({ isCollection: vi.fn(async () => false), charge: found(500) }), "debits another amount"],
      [
        "a collection lookup that failed, and no such credit",
        creditsTypedData(),
        deps({ isCollection: vi.fn(async () => Promise.reject(new Error("down"))), charge: notFound }),
        "holds no such credit for this account",
      ],
      [
        "a seller whose code isn't Decentraland's, and a settled credit",
        creditsTypedData(),
        deps({ isWithoutCode: vi.fn(async (a: string) => a === BUYER), charge: found(50, 1, "settled") }),
        "is no longer pending",
      ],
    ];
    for (const [what, typedData, d, reason] of cases) {
      const result = await review(typedData, d);
      expect(result, what).toMatchObject({ kind: "refused", rejection: { kind: "charge_mismatch", code: -32602 } });
      expect((result as { rejection: { message: string } }).rejection.message, what).toContain(reason);
      expect(d.item, what).not.toHaveBeenCalled();
    }
    // A charge the ledger holds as this item's, but that can't be priced without the rate: nothing to refuse, nothing vouched.
    expect(await review(manaPurchase, deps({ ...noRate, charge: found(260) }))).toEqual({
      kind: "generic",
      expiresAt: DEADLINE,
      chainId: POLYGON,
    });
  });

  it("refuses a purchase whose credit or listing lapsed since it was loaded, rather than drop its deadline", async () => {
    const atCreditExpiry = deps({ now: () => (NOW_SECONDS + 600) * 1000 });
    const lapsedCredit = await review(creditsTypedData(), atCreditExpiry);
    expect(lapsedCredit).toMatchObject({ kind: "refused", rejection: { kind: "unrelayed_call", code: -32602 } });
    expect((lapsedCredit as { rejection: { message: string } }).rejection.message).toContain("(expired)");
    expect(atCreditExpiry.charge).not.toHaveBeenCalled();
    const shortListing = creditsTypedData(creditsCall({ externalCallData: acceptCall([trade({ expiration: BigInt(NOW_SECONDS + 60) })]) }));
    expect(await review(shortListing, deps())).toMatchObject({ kind: "screen", review: { purchase: { expiresAt: BigInt(NOW_SECONDS + 60) } } });
    expect(await review(shortListing, deps({ now: () => (NOW_SECONDS + 60) * 1000 }))).toMatchObject({
      kind: "refused",
      rejection: { kind: "unrelayed_call" },
    });
  });

  it("is no credits purchase at all for another sender, another contract's typed data, or another method", async () => {
    expect(await review(creditsTypedData(), deps(), SELLER)).toBeNull();
    const base = creditsTypedData();
    const elsewhere = { ...base, primaryType: "Permit", domain: { ...base.domain, verifyingContract: SELLER } };
    expect(await review(elsewhere)).toBeNull();
    expect(await creditsReview("personal_sign", ["hello", BUYER], BUYER, POLYGON, deps())).toBeNull();
  });

  it("refuses anything else signed for the Credits contract, as loading the request does", async () => {
    expect(await review({ ...creditsTypedData(), primaryType: "Permit" })).toMatchObject({
      kind: "refused",
      rejection: { kind: "unrelayed_call", code: -32602 },
    });
  });
});

describe("fetchCollectionItem", () => {
  it("reads the item's entity from the node's catalyst, with the thumbnail served by its hash", async () => {
    const fetchImpl = vi.fn(async (_url: string, _init?: RequestInit) =>
      new Response(
        JSON.stringify([
          {
            metadata: { name: "Golden Helmet", rarity: "Legendary", thumbnail: "thumbnail.png" },
            content: [{ file: "thumbnail.png", hash: "bafkreiabcdefghijklmnop" }],
          },
        ]),
      ),
    );
    expect(await fetchCollectionItem(COLLECTION, "7", POLYGON, fetchImpl as unknown as typeof fetch)).toEqual({
      name: "Golden Helmet",
      imageUrl: "/content/contents/bafkreiabcdefghijklmnop",
      rarity: "legendary",
    });
    expect(fetchImpl.mock.calls[0][0]).toBe("/content/entities/active");
    expect(JSON.parse(String(fetchImpl.mock.calls[0][1]?.body))).toEqual({
      pointers: [`urn:decentraland:matic:collections-v2:${COLLECTION}:7`],
    });
  });

  it("fails when there's no entity, and drops a thumbnail hash that isn't one", async () => {
    await expect(fetchCollectionItem(COLLECTION, "7", POLYGON, (async () => new Response("[]")) as unknown as typeof fetch)).rejects.toThrow(
      /No entity/,
    );
    const odd = (async () =>
      new Response(JSON.stringify([{ metadata: { name: "Hat" }, content: [{ file: "thumbnail.png", hash: "../../evil" }] }]))) as unknown as typeof fetch;
    expect((await fetchCollectionItem(COLLECTION, "7", POLYGON, odd)).imageUrl).toBe("");
    await expect(fetchCollectionItem(COLLECTION, "7", 1)).rejects.toThrow(/indexed/);
  });

  it("lets go of a failed answer's body, and stops reading one past the size cap", async () => {
    const failed = new Response("unavailable", { status: 503 });
    const cancel = vi.spyOn(failed.body!, "cancel");
    await expect(fetchCollectionItem(COLLECTION, "7", POLYGON, (async () => failed) as unknown as typeof fetch)).rejects.toThrow("503");
    expect(cancel).toHaveBeenCalledOnce();

    // A body that keeps coming: reading stops, and the stream is cancelled, once it passes the cap.
    let pulled = 0;
    let cancelled = false;
    const endless = new ReadableStream<Uint8Array>({
      pull(controller) {
        pulled += 1;
        controller.enqueue(new Uint8Array(64 * 1024));
      },
      cancel() {
        cancelled = true;
      },
    });
    await expect(
      fetchCollectionItem(COLLECTION, "7", POLYGON, (async () => new Response(endless, { status: 200 })) as unknown as typeof fetch),
    ).rejects.toThrow(/too large/);
    expect(cancelled).toBe(true);
    expect(pulled).toBeLessThan(16);
  });
});
