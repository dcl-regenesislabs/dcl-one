import { encodeAbiParameters, encodeFunctionData } from "viem";
import { describe, expect, it, vi } from "vitest";

import { COLLECTION_ABI, MANA_ABI } from "./auth-relay-abis";
import { POLYGON, type RpcCall } from "./auth-relay-contracts";
import { routeTransaction, type TransactionRoute } from "./auth-request-route";
import {
  fetchCreatorPlace,
  fetchTokenMetadata,
  httpsUrl,
  placeLocation,
  readGift,
  readTip,
  transferReview,
  type TransferReviewDeps,
} from "./auth-transfer";

const SENDER = "0x1234567890abcdef1234567890abcdef12345678";
const OTHER = "0x9999999999999999999999999999999999999999";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const ZERO = "0x0000000000000000000000000000000000000000";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const COLLECTION = "0x00000000000000000000000000000000000c011e";

async function relayed(to: string, data: string): Promise<Extract<TransactionRoute, { kind: "relayed" }>> {
  const route = await routeTransaction([{ to, data }], { relayChainId: POLYGON, isCollection: async () => true });
  if (route.kind !== "relayed") throw new Error("expected a relayed route");
  return route;
}

const tipOf = (to: string, wei: bigint) => encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [to, wei] });
const giftOf = (from: string, to: string, id: bigint) =>
  encodeFunctionData({ abi: COLLECTION_ABI, functionName: "transferFrom", args: [from, to, id] });

const json = (body: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

describe("readTip and readGift", () => {
  it("read a MANA transfer and a collection transferFrom, with lowercased addresses", async () => {
    expect(readTip(await relayed(POLYGON_MANA, tipOf(RECIPIENT.toUpperCase().replace("0X", "0x"), 5n)))).toEqual({
      recipient: RECIPIENT,
      amountWei: 5n,
    });
    expect(readGift(await relayed(COLLECTION, giftOf(SENDER, RECIPIENT, 9n)))).toEqual({
      from: SENDER,
      recipient: RECIPIENT,
      tokenId: 9n,
    });
  });

  it("read nothing else: a safe transfer that calls its recipient, or the other contract's call", async () => {
    // Every other function is refused before a screen is considered (auth-request-route.ts).
    const safe = encodeFunctionData({
      abi: COLLECTION_ABI,
      functionName: "safeTransferFrom",
      args: [SENDER, RECIPIENT, 1n],
    });
    expect(readGift(await relayed(COLLECTION, safe))).toBeNull();
    expect(readGift(await relayed(POLYGON_MANA, tipOf(RECIPIENT, 5n)))).toBeNull();
  });
});

describe("httpsUrl", () => {
  it("keeps an absolute https URL only", () => {
    expect(httpsUrl(" https://a.example/x.png ")).toBe("https://a.example/x.png");
    for (const value of ["http://a.example/x", "ipfs://Qm", "data:image/png;base64,AA", "/relative", "javascript:alert(1)", 7, null]) {
      expect(httpsUrl(value), String(value)).toBeNull();
    }
  });
});

describe("placeLocation", () => {
  it("names a world by its NAME, and a Genesis City place by a parcel it is deployed on", () => {
    expect(placeLocation({ world: true, world_name: "moira.dcl.eth" })).toEqual({ kind: "world", name: "moira.dcl.eth" });
    expect(placeLocation({ world: false, base_position: "-1,-2", positions: ["-1,-1", "-1,-2"] })).toEqual({
      kind: "genesis",
      position: "-1,-2",
    });
    expect(placeLocation({ base_position: "50,50", positions: ["-1,-1", "-1,-2"] }), "a base it isn't on").toEqual({
      kind: "genesis",
      position: "-1,-1",
    });
  });

  it("locates nothing a place could make up", () => {
    expect(placeLocation({ world: true, world_name: "" })).toBeNull();
    expect(placeLocation({ base_position: "1,1", positions: [] })).toBeNull();
    expect(placeLocation({ base_position: "1,1", positions: ["here", "99999,1"] })).toBeNull();
  });
});

describe("fetchCreatorPlace", () => {
  const place = {
    title: "Moira's Gallery",
    image: "https://places.example/gallery.png",
    world: false,
    base_position: "10,20",
    positions: ["10,20"],
    creator_address: RECIPIENT.toLowerCase(),
  };

  it("asks the node's Places API for exactly one place by that creator", async () => {
    const fetchImpl = vi.fn(async (_url: string) => json({ ok: true, data: [place] }));
    expect(await fetchCreatorPlace(RECIPIENT.toUpperCase().replace("0X", "0x"), fetchImpl as unknown as typeof fetch)).toEqual({
      name: "Moira's Gallery",
      imageUrl: "https://places.example/gallery.png",
      location: { kind: "genesis", position: "10,20" },
    });
    expect(fetchImpl.mock.calls[0][0]).toBe(`/places/api/places?creator_address=${RECIPIENT}&only_served_creator=true`);
  });

  it("shows no place for none, several, one nothing locates, or any failure", async () => {
    const answer = (response: Response | Error) =>
      fetchCreatorPlace(RECIPIENT, (async () => {
        if (response instanceof Error) throw response;
        return response;
      }) as unknown as typeof fetch);
    expect(await answer(json({ ok: true, data: [] }))).toBeNull();
    expect(await answer(json({ ok: true, data: [place, place] }))).toBeNull();
    expect(await answer(json({ ok: true, data: [{ ...place, positions: [] }] }))).toBeNull();
    expect(await answer(json({ ok: false, data: [place] }))).toBeNull();
    expect(await answer(json({}, 503))).toBeNull();
    expect(await answer(new TypeError("Failed to fetch"))).toBeNull();
  });

  it("skips a place whose served creator is another wallet, as a node that does not read the flag answers", async () => {
    const spoofed = { ...place, title: "Not theirs", creator_address: "0x00000000000000000000000000000000000e0001" };
    const answer = (data: unknown[]) =>
      fetchCreatorPlace(RECIPIENT, (async () => json({ ok: true, data })) as unknown as typeof fetch);
    expect((await answer([spoofed, place]))?.name).toBe("Moira's Gallery");
    expect(await answer([spoofed])).toBeNull();
    expect(await answer([{ ...place, creator_address: undefined }])).toBeNull();
    expect(await answer([place, { ...place, title: "Second" }])).toBeNull();
  });

  it("lets go of a failed answer's unread body", async () => {
    const failed = new Response("unavailable", { status: 503 });
    const cancel = vi.spyOn(failed.body!, "cancel");
    expect(await fetchCreatorPlace(RECIPIENT, (async () => failed) as unknown as typeof fetch)).toBeNull();
    expect(cancel).toHaveBeenCalledOnce();
  });

  it("drops a picture that isn't https, and shows the title as an untrusted label", async () => {
    const shown = await fetchCreatorPlace(RECIPIENT, (async () =>
      json({ ok: true, data: [{ ...place, title: "Gallery\u{202e}", image: "http://lan.example/x.png" }] })) as unknown as typeof fetch);
    expect(shown?.imageUrl).toBe("");
    expect(shown?.name).toBe("Gallery\\u{202e}");
  });
});

describe("fetchTokenMetadata", () => {
  const uriAnswer = (uri: string): RpcCall => vi.fn(async () => encodeAbiParameters([{ type: "string" }], [uri]));

  it("reads tokenURI through Decentraland's RPC, then the metadata it names", async () => {
    const rpc = uriAnswer("https://meta.example/7");
    const fetchImpl = vi.fn(async (_url: string) =>
      json({ name: "Golden Helmet", image: "https://meta.example/7.png", attributes: [{ trait_type: "Rarity", value: "Mythic" }] }),
    );
    expect(await fetchTokenMetadata(COLLECTION, 7n, POLYGON, rpc, fetchImpl as unknown as typeof fetch)).toEqual({
      name: "Golden Helmet",
      imageUrl: "https://meta.example/7.png",
      rarity: "mythic",
    });
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_call", [
      { to: COLLECTION, data: encodeFunctionData({ abi: COLLECTION_ABI, functionName: "tokenURI", args: [7n] }) },
      "latest",
    ]);
    expect(fetchImpl.mock.calls[0][0]).toBe("https://meta.example/7");
  });

  it("fetches nothing that isn't https, and throws so the gift screen isn't shown", async () => {
    const fetchImpl = vi.fn(async () => json({}));
    await expect(
      fetchTokenMetadata(COLLECTION, 7n, POLYGON, uriAnswer("http://192.168.0.1/7"), fetchImpl as unknown as typeof fetch),
    ).rejects.toThrow(/https/);
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("throws, fetching nothing, when Decentraland's RPC can't read tokenURI", async () => {
    const fetchImpl = vi.fn(async () => json({}));
    const failing: RpcCall = vi.fn(async () => {
      throw new Error("The RPC answered 502");
    });
    await expect(fetchTokenMetadata(COLLECTION, 7n, POLYGON, failing, fetchImpl as unknown as typeof fetch)).rejects.toThrow("502");
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("refuses metadata past the size cap, declared or streamed", async () => {
    const big = "x".repeat(256 * 1024 + 1);
    const declared = (async () => json({ name: "a" }, 200, { "content-length": String(big.length) })) as unknown as typeof fetch;
    await expect(fetchTokenMetadata(COLLECTION, 7n, POLYGON, uriAnswer("https://meta.example/7"), declared)).rejects.toThrow(
      /too large/,
    );
    const streamed = (async () => new Response(JSON.stringify({ name: big }))) as unknown as typeof fetch;
    await expect(fetchTokenMetadata(COLLECTION, 7n, POLYGON, uriAnswer("https://meta.example/7"), streamed)).rejects.toThrow(
      /too large/,
    );
  });

  it("reads an unknown or missing rarity as common, and a non-https image as none", async () => {
    const fetchImpl = (async () =>
      json({ name: "Hat", image: "ipfs://Qm", attributes: [{ trait_type: "Rarity", value: "shiny" }] })) as unknown as typeof fetch;
    expect(await fetchTokenMetadata(COLLECTION, 7n, POLYGON, uriAnswer("https://meta.example/7"), fetchImpl)).toEqual({
      name: "Hat",
      imageUrl: "",
      rarity: "common",
    });
  });
});

describe("transferReview", () => {
  const deps = (overrides: Partial<TransferReviewDeps> = {}): TransferReviewDeps => ({
    place: vi.fn(async () => null),
    metadata: vi.fn(async () => ({ name: "Golden Helmet", imageUrl: "", rarity: "rare" })),
    ...overrides,
  });

  it("shows a tip with its exact amount, and its place when there is one", async () => {
    const place = { name: "Gallery", imageUrl: "", location: { kind: "world" as const, name: "moira.dcl.eth" } };
    const d = deps({ place: vi.fn(async () => place) });
    expect(await transferReview(await relayed(POLYGON_MANA, tipOf(RECIPIENT, 1_500_000_000_000_000_001n)), SENDER, d)).toEqual({
      kind: "tip",
      amount: "1.500000000000000001",
      recipient: RECIPIENT,
      chainId: POLYGON,
      place,
      facts: expect.arrayContaining([
        { label: "Function", value: "transfer" },
        { label: "Amount", value: "1.500000000000000001 MANA" },
      ]),
    });
    expect(d.place).toHaveBeenCalledWith(RECIPIENT);
  });

  it("shows a tip without a place when the lookup fails", async () => {
    const d = deps({ place: vi.fn(async () => Promise.reject(new Error("down"))) });
    expect(await transferReview(await relayed(POLYGON_MANA, tipOf(RECIPIENT, 10n ** 18n)), null, d)).toMatchObject({
      kind: "tip",
      amount: "1",
      place: null,
    });
  });

  it("shows a gift of the reviewing account's own token, with its item", async () => {
    const d = deps();
    expect(await transferReview(await relayed(COLLECTION, giftOf(SENDER, RECIPIENT, 3n)), SENDER.toUpperCase().replace("0X", "0x"), d)).toEqual({
      kind: "gift",
      recipient: RECIPIENT,
      chainId: POLYGON,
      collection: COLLECTION,
      tokenId: "3",
      name: "Golden Helmet",
      imageUrl: "",
      rarity: "rare",
      facts: expect.arrayContaining([
        { label: "Function", value: "transferFrom" },
        { label: "Token", value: "#3" },
      ]),
    });
    expect(d.metadata).toHaveBeenCalledWith(COLLECTION, 3n, POLYGON);
  });

  it("keeps the generic review for anyone else's token, no known account, the zero address, or an unreadable item", async () => {
    expect(await transferReview(await relayed(COLLECTION, giftOf(OTHER, RECIPIENT, 3n)), SENDER, deps())).toBeNull();
    expect(await transferReview(await relayed(COLLECTION, giftOf(SENDER, RECIPIENT, 3n)), null, deps())).toBeNull();
    expect(await transferReview(await relayed(COLLECTION, giftOf(SENDER, ZERO, 3n)), SENDER, deps())).toBeNull();
    expect(await transferReview(await relayed(POLYGON_MANA, tipOf(ZERO, 1n)), SENDER, deps())).toBeNull();
    const unreadable = deps({ metadata: vi.fn(async () => Promise.reject(new Error("no tokenURI"))) });
    expect(await transferReview(await relayed(COLLECTION, giftOf(SENDER, RECIPIENT, 3n)), SENDER, unreadable)).toBeNull();
  });
});
