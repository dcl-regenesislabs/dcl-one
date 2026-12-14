// from: shop@053885fd:app/src/lib/storeCatalogue.ts
// The creator's published items from the public catalogue, and the Builder's catalogue completed with the collections
// it left out. The Builder can omit collections a creator published and sells (seen on real stores), and a sale from
// one of them then has no name, no thumbnail and no collection.

import { type ShopClient } from "../api/shop";
import type { PublishableItem } from "./collections";
import { RARITY_MAX_SUPPLY } from "./publishableInventory";

const PAGE = 100;

type RawRow = {
  id: string;
  name: string;
  contractAddress: string;
  itemId?: string | null;
  network?: string | null;
  chainId?: number | null;
  category: string;
  rarity?: string;
  thumbnail?: string;
  available?: string | number | null;
  /** Seconds. */
  createdAt?: number;
};

type RawCollection = { contractAddress: string; name?: string | null; chainId?: number | null; network?: string | null };

function chainOf(entry: { chainId?: number | null; network?: string | null }): number {
  if (typeof entry.chainId === "number") return entry.chainId;
  const network = (entry.network ?? "").toUpperCase();
  return network === "ETHEREUM" ? 1 : network === "MATIC" || network === "POLYGON" ? 137 : Number.MAX_SAFE_INTEGER;
}

/**
 * One network per contract address. The page keys a collection by its address, so a contract the feeds return on two
 * networks would otherwise show one network's items under the other's row. The lowest chain id wins, whatever order the
 * feeds answer in.
 */
export function oneNetworkPerContract<T extends { contractAddress: string; chainId?: number | null; network?: string | null }>(rows: T[]): T[] {
  const chosen = new Map<string, number>();
  for (const row of rows) {
    const contract = row.contractAddress.toLowerCase();
    const chain = chainOf(row);
    const kept = chosen.get(contract);
    if (kept === undefined || chain < kept) chosen.set(contract, chain);
  }
  return rows.filter((row) => chosen.get(row.contractAddress.toLowerCase()) === chainOf(row));
}

/**
 * The creator's published items from the public feeds. Supply comes from `available` against the rarity's cap, which
 * is the remaining supply the item page shows a buyer rather than a listing's stock.
 */
export async function fetchPublicCatalogue(creator: string, c: ShopClient, signal?: AbortSignal): Promise<PublishableItem[]> {
  const account = creator.toLowerCase();
  // The two reads stop together: once either fails, or the caller's signal aborts, the item pages ask for no more, so
  // a failed name lookup cannot leave them running.
  let failed = false;
  const stopped = () => failed || !!signal?.aborted;
  const settle = <T>(read: Promise<T>) =>
    read.catch((error: unknown) => {
      failed = true;
      throw error;
    });
  const [collections, rows] = await Promise.all([
    settle(c.market.collections<{ data?: RawCollection[] }>({ creator: account, first: PAGE, skip: 0, sortBy: "newest" }, { signal })),
    settle(fetchCreatorRows(account, c, signal, stopped)),
  ]);
  // The item rows decide which network each address shows; its name is then looked up for that same network. The name
  // feed reads only the newest collections while the items are read in full, so the two can disagree, and a name from
  // the other network's collection would label these items wrongly. A name the feed gives without a network is used
  // when no network-specific one matches; with neither, the item's own name stands in, as before.
  const names = new Map<string, string>();
  for (const collection of collections.data ?? []) {
    const address = collection.contractAddress.toLowerCase();
    const known = typeof collection.chainId === "number" || !!collection.network;
    names.set(known ? `${address}:${chainOf(collection)}` : `${address}:?`, collection.name ?? "");
  }
  return oneNetworkPerContract(rows).map((row) => {
    const contractAddress = row.contractAddress.toLowerCase();
    const known = typeof row.chainId === "number" || !!row.network;
    const collectionName = (known ? names.get(`${contractAddress}:${chainOf(row)}`) : undefined) || names.get(`${contractAddress}:?`) || (known ? "" : [...names.entries()].find(([key]) => key.startsWith(`${contractAddress}:`))?.[1]) || row.name;
    const rarity = (row.rarity ?? "common").toLowerCase();
    const max = RARITY_MAX_SUPPLY[rarity] ?? 0;
    const remaining = Number(row.available ?? 0) || 0;
    return {
      id: row.id,
      // Empty: the Builder's id is what its URLs take, and the Builder is exactly what did not return these.
      collectionId: "",
      collectionName,
      contractAddress,
      blockchainItemId: String(row.itemId ?? ""),
      name: row.name,
      category: row.category,
      rarity,
      thumbnail: row.thumbnail ?? "",
      type: row.category === "emote" ? "emote" : "wearable",
      isPublished: true,
      isApproved: true,
      totalSupply: Math.max(0, max - remaining),
      maxSupply: max,
      remainingSupply: remaining,
      createdAt: row.createdAt ? row.createdAt * 1000 : undefined,
      minters: [],
    };
  });
}

/**
 * The Builder's catalogue, plus the public items of every collection the Builder did not return. Collections the
 * Builder does return are never replaced: its figures are the ones the rest of the page is built on. A public
 * collection at the same address as one of the Builder's, on another network, is left out too: the page keys a
 * collection by its address, and merging the two would put one network's items under the other's row. The added rows
 * are for display only; writes resolve against the Builder's items alone.
 */
export function withMissingCollections(builder: PublishableItem[], publicItems: PublishableItem[]): PublishableItem[] {
  const known = new Set(builder.map((item) => item.contractAddress.toLowerCase()));
  return [...builder, ...publicItems.filter((item) => !known.has(item.contractAddress.toLowerCase()))];
}

/** Every page of the creator's rows; a stopped read asks for no further page. */
async function fetchCreatorRows(creator: string, c: ShopClient, signal: AbortSignal | undefined, stopped: () => boolean): Promise<RawRow[]> {
  const all: RawRow[] = [];
  for (let skip = 0; ; skip += PAGE) {
    if (stopped()) throw new DOMException("The public catalogue read was cancelled", "AbortError");
    const res = await c.catalog.items<{ data?: RawRow[] }>({ creator, first: PAGE, skip, includeSocialEmotes: "false" }, { signal });
    const page = res.data ?? [];
    all.push(...page);
    if (page.length < PAGE) return all;
  }
}
