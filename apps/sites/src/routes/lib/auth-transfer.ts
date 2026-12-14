// from: auth@e081cc6:src/components/Pages/RequestPage/utils.ts (decodeManaTransferData, decodeNftTransferData,
//       fetchNftMetadata, getPlaceLocation, fetchPlaceByCreatorAddress), RequestPage.tsx (reviewDecentralandTransaction:
//       the branded tip and gift screens, and when a request may have one), types.ts (PlaceLocation).
// decentraland/auth is Apache-2.0.
// The tip and gift screens: what a relayed call to MANA or a collection may be shown as instead of its raw payload. They
// stand in for the payload only when the call is exactly a tip or a gift and nothing else: a MANA `transfer`, or the
// `transferFrom` of one token the reviewing account holds. Both are functions that call no address they are handed, so
// the recipient runs no code inside the transaction and the screen's three facts (who, what, how much) are the whole
// call. Everything the screens add (a profile, a place, a picture) is decoration: when it can't be had, a tip is shown
// without it, and a gift falls back to the generic review.
import { decodeFunctionResult, encodeFunctionData, formatEther, parseAbi } from "viem";

import { formatUntrustedLabel } from "@/data/lib/auth/untrusted-label";
import { RARITIES as ITEM_RARITIES } from "@/data/lib/creators/rarities";

import type { RpcCall } from "./auth-relay-contracts";
import { relayedFacts, type RelayedFact } from "./auth-relay-facts";
import type { TransactionRoute } from "./auth-request-route";

type RelayedRoute = Extract<TransactionRoute, { kind: "relayed" }>;

/**
 * Where a place is, as opposed to what it calls itself: the part of the block a scene can't make up. A Genesis City
 * parcel is held by whoever owns that LAND, and a world is addressed by a NAME that is an NFT.
 */
export type PlaceLocation = { kind: "genesis"; position: string } | { kind: "world"; name: string };

export type TipPlace = { name: string; imageUrl: string; location: PlaceLocation };

/** Every screen states what is signed, read from the decoded call (auth-relay-facts.ts). */
type SignedCall = { facts: RelayedFact[] };

export type TransferReview = SignedCall &
  (
  | {
      kind: "tip";
      /** The exact amount, in MANA (formatEther trims trailing zeros). */
      amount: string;
      recipient: `0x${string}`;
      chainId: number;
      /**
       * The one place the catalogue serves with the recipient as its `creator_address`, when there is exactly one and
       * something locates it (fetchCreatorPlace). That is a listing, not proof of authorship: a derived place serves the
       * creator its scene names, else the deployment's signer; a mirrored place serves its upstream owner when it has
       * one, else its upstream `creator_address`.
       */
      place: TipPlace | null;
    }
  | {
      kind: "gift";
      recipient: `0x${string}`;
      chainId: number;
      collection: `0x${string}`;
      tokenId: string;
      name: string;
      imageUrl: string;
      rarity: string;
    }
  );

const ZERO_ADDRESS = "0x0000000000000000000000000000000000000000";

function lower(address: string): `0x${string}` {
  return address.toLowerCase() as `0x${string}`;
}

/** The recipient and amount of a MANA `transfer`; null for any other call. */
export function readTip(route: RelayedRoute): { recipient: `0x${string}`; amountWei: bigint } | null {
  if (route.contract.kind !== "mana" || route.call.functionName !== "transfer") return null;
  const [to, amount] = route.call.args;
  if (typeof to !== "string" || typeof amount !== "bigint") return null;
  return { recipient: lower(to), amountWei: amount };
}

/**
 * The sender, recipient and token of a collection's `transferFrom`; null for any other call. `safeTransferFrom` stays on
 * the generic review: it calls its recipient (`onERC721Received`), so a contract there could make it do more than the
 * screen says. The Explorer's gift sends `transferFrom`.
 */
export function readGift(route: RelayedRoute): { from: `0x${string}`; recipient: `0x${string}`; tokenId: bigint } | null {
  if (route.contract.kind !== "collection" || route.call.functionName !== "transferFrom") return null;
  const [from, to, tokenId] = route.call.args;
  if (typeof from !== "string" || typeof to !== "string" || typeof tokenId !== "bigint") return null;
  return { from: lower(from), recipient: lower(to), tokenId };
}

/** An absolute https URL, or null: a URL a request's contract chose is never fetched or shown over anything else. */
export function httpsUrl(value: unknown): string | null {
  if (typeof value !== "string") return null;
  try {
    const url = new URL(value.trim());
    return url.protocol === "https:" ? url.toString() : null;
  } catch {
    return null;
  }
}

const BASE_POSITION_RE = /^-?\d{1,4},-?\d{1,4}$/;

/**
 * The place's location, or null when nothing locates it. A world is named by its NAME; a Genesis City place by one of
 * the parcels it is deployed on (`positions`, the deployment's own pointers), its declared base when that is one of them.
 */
export function placeLocation(place: Record<string, unknown>): PlaceLocation | null {
  if (place.world === true) {
    const name = formatUntrustedLabel(place.world_name, 64);
    return name ? { kind: "world", name } : null;
  }
  const parcels = (Array.isArray(place.positions) ? place.positions : [])
    .filter((p): p is string => typeof p === "string")
    .map((p) => p.trim())
    .filter((p) => BASE_POSITION_RE.test(p));
  if (parcels.length === 0) return null;
  const declared = typeof place.base_position === "string" ? place.base_position.trim() : "";
  return { kind: "genesis", position: parcels.includes(declared) ? declared : parcels[0] };
}

const LOOKUP_TIMEOUT_MS = 10_000;

/**
 * The place whose served `creator_address` is `creator`, from the node's Places API: only when there is exactly one, and
 * something locates it. The API's `creator_address` filter alone also matches the creator a mirrored place's document
 * names beside its owner; `only_served_creator` has the node answer only the rows whose served `creator_address` is this
 * wallet. The same check runs here on what comes back, for a node that does not read the flag. A place derived from a
 * scene deployment serves the creator its scene names, else the deployment's signer; a mirrored place serves its
 * upstream owner when it has one, else its upstream `creator_address`. Any deployer can name any wallet,
 * so a place shown because its scene names this wallet does not prove the wallet deployed it, and a second place
 * serving the wallet leaves none shown.
 * Never throws: a place is decoration on a tip, and a lookup that fails shows the tip without one.
 */
export async function fetchCreatorPlace(creator: string, fetchImpl: typeof fetch = fetch): Promise<TipPlace | null> {
  const wallet = creator.toLowerCase();
  try {
    const res = await fetchImpl(`/places/api/places?creator_address=${wallet}&only_served_creator=true`, {
      signal: AbortSignal.timeout(LOOKUP_TIMEOUT_MS),
    });
    if (!res.ok) {
      await res.body?.cancel().catch(() => {});
      return null;
    }
    const body = (await res.json()) as { ok?: unknown; data?: unknown };
    if (body.ok !== true || !Array.isArray(body.data)) return null;
    const own = (body.data as Record<string, unknown>[]).filter(
      (p) => typeof p?.creator_address === "string" && p.creator_address.toLowerCase() === wallet,
    );
    if (own.length !== 1) return null;
    const place = own[0];
    const location = placeLocation(place);
    if (!location) return null;
    return { name: formatUntrustedLabel(place.title, 64) || "Unknown place", imageUrl: httpsUrl(place.image) ?? "", location };
  } catch {
    return null;
  }
}

const TOKEN_URI_ABI = parseAbi(["function tokenURI(uint256 _tokenId) view returns (string)"]);
const MAX_METADATA_BYTES = 256 * 1024;
/** The rarities an item can have; anything else is read as common. */
export const RARITIES: ReadonlySet<string> = new Set(ITEM_RARITIES);

/** Reads at most `max` bytes of a body; throws past it, so a hostile host can't make the page buffer more. */
export async function readCapped(res: Response, max: number): Promise<string> {
  const declared = Number(res.headers.get("content-length") ?? 0);
  if (declared > max) {
    await res.body?.cancel().catch(() => undefined);
    throw new Error("The answer is too large");
  }
  const reader = res.body?.getReader();
  if (!reader) return "";
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      await reader.cancel().catch(() => undefined);
      throw new Error("The answer is too large");
    }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder().decode(bytes);
}

/**
 * A collection token's name, picture and rarity: `tokenURI` read through Decentraland's RPC, then that metadata, from
 * an https URL only, bounded in time and size. Throws when it can't be had: a gift screen without its item is not shown.
 */
export async function fetchTokenMetadata(
  collection: string,
  tokenId: bigint,
  chainId: number,
  rpc: RpcCall,
  fetchImpl: typeof fetch = fetch,
): Promise<{ name: string; imageUrl: string; rarity: string }> {
  const data = encodeFunctionData({ abi: TOKEN_URI_ABI, functionName: "tokenURI", args: [tokenId] });
  const result = await rpc(chainId, "eth_call", [{ to: collection, data }, "latest"]);
  const uri = decodeFunctionResult({ abi: TOKEN_URI_ABI, functionName: "tokenURI", data: result as `0x${string}` });
  const url = httpsUrl(uri);
  if (!url) throw new Error("The token's metadata isn't at an https URL");
  const res = await fetchImpl(url, { signal: AbortSignal.timeout(LOOKUP_TIMEOUT_MS) });
  if (!res.ok) {
    await res.body?.cancel().catch(() => undefined);
    throw new Error(`The token's metadata answered ${res.status}`);
  }
  const metadata = JSON.parse(await readCapped(res, MAX_METADATA_BYTES)) as unknown;
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) throw new Error("The metadata isn't an object");
  const fields = metadata as Record<string, unknown>;
  const attributes = Array.isArray(fields.attributes) ? fields.attributes : [];
  const rarity = attributes
    .map((a) => (a && typeof a === "object" ? (a as Record<string, unknown>) : {}))
    .find((a) => a.trait_type === "Rarity")?.value;
  const rarityName = typeof rarity === "string" && RARITIES.has(rarity.toLowerCase()) ? rarity.toLowerCase() : "common";
  return {
    name: formatUntrustedLabel(fields.name, 64),
    imageUrl: httpsUrl(fields.image ?? fields.image_url) ?? "",
    rarity: rarityName,
  };
}

export type TransferReviewDeps = {
  place: (creator: string) => Promise<TipPlace | null>;
  metadata: (collection: string, tokenId: bigint, chainId: number) => Promise<{ name: string; imageUrl: string; rarity: string }>;
};

/**
 * The tip or gift screen a relayed call may be shown as, built before anything is shown; null keeps the generic review.
 * A gift is only the reviewing account's own token, to someone else: a transfer from any other account, or to the zero
 * address, is shown as the payload it is.
 */
export async function transferReview(
  route: RelayedRoute,
  sender: string | null,
  deps: TransferReviewDeps,
): Promise<TransferReview | null> {
  const chainId = route.contract.chainId;
  const tip = readTip(route);
  if (tip) {
    if (tip.recipient === ZERO_ADDRESS) return null;
    const place = await deps.place(tip.recipient).catch(() => null);
    return {
      kind: "tip",
      amount: formatEther(tip.amountWei),
      recipient: tip.recipient,
      chainId,
      place,
      facts: relayedFacts(route),
    };
  }
  const gift = readGift(route);
  if (!gift || !sender || gift.from !== sender.toLowerCase() || gift.recipient === ZERO_ADDRESS) return null;
  try {
    const item = await deps.metadata(route.contract.address, gift.tokenId, chainId);
    return {
      kind: "gift",
      recipient: gift.recipient,
      chainId,
      collection: route.contract.address,
      tokenId: gift.tokenId.toString(),
      ...item,
      facts: relayedFacts(route),
    };
  } catch {
    return null;
  }
}
