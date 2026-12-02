// from: shop@94584a5c:app/src/lib/builder.ts
// A creator's published collections and items from the builder server, over the node's /builder-api
// (the Builder boundary: the Shop reads, the Builder authors). Requests are signed with the Shop's
// signer, over the exact path sent, like every other Shop request. The builder UUID is NOT the on-chain
// item id: a listing and a trade name `blockchainItemId`.

import type { PublishableItem } from "./collections";

type RawCollection = {
  id: string;
  name: string;
  eth_address: string;
  contract_address: string | null;
  is_published: boolean;
  is_approved: boolean;
  minters?: string[];
};

type RawItem = {
  id: string;
  collection_id: string;
  contract_address?: string | null;
  blockchain_item_id: string | null;
  name: string;
  thumbnail?: string;
  contents?: Record<string, string>;
  is_published?: boolean;
  is_approved?: boolean;
  total_supply?: string | number;
  created_at?: string;
  /** The node's on-chain rows (`/{address}/items`) send these instead of `created_at` and `thumbnail`. */
  createdAt?: string | null;
  image?: string | null;
  rarity?: string;
  type?: "wearable" | "emote";
  data?: { category?: string; wearable?: { category?: string }; emote?: { category?: string } };
};

type Paginated<T> = { results: T[] } | { data: T[] } | T[];

function unwrapList<T>(payload: Paginated<T>): T[] {
  if (Array.isArray(payload)) return payload;
  if ("results" in payload && Array.isArray(payload.results)) return payload.results;
  if ("data" in payload && Array.isArray(payload.data)) return payload.data;
  return [];
}

export type CreatorCollection = {
  id: string;
  name: string;
  contractAddress: string;
  isPublished: boolean;
  isApproved: boolean;
  minters: string[];
};

/** @dcl/schemas `Rarity.getMaxSupply`. */
export const RARITY_MAX_SUPPLY: Record<string, number> = {
  common: 100_000,
  uncommon: 10_000,
  rare: 5_000,
  epic: 1_000,
  legendary: 100,
  exotic: 50,
  mythic: 10,
  unique: 1,
};

export type BuilderInventoryReads = {
  base: string;
  get<T>(path: string): Promise<T>;
  includeSoldOut?: boolean;
};

function epochMillis(iso: string | null | undefined): number | undefined {
  const ms = iso ? Date.parse(iso) : NaN;
  return Number.isNaN(ms) ? undefined : ms;
}

function categoryOf(item: RawItem): string {
  return item.data?.wearable?.category ?? item.data?.emote?.category ?? item.data?.category ?? item.type ?? "wearable";
}

function contentUrl(hash: string, base: string): string {
  return `${base}/storage/contents/${hash}`;
}

function fromContents(name: string | undefined, contents: Record<string, string> | undefined, base: string): string {
  if (!name) return "";
  if (/^https?:\/\//.test(name)) return name;
  const hash = contents?.[name];
  if (hash) return contentUrl(hash, base);
  if (/^(ba|Qm)/.test(name)) return contentUrl(name, base);
  return "";
}

/** Upstream `fetchCreatorCollections`: the creator's published collections, as the node filters them, that have a contract (the only ones that can be listed). */
export async function fetchCreatorCollections(address: string, opts: BuilderInventoryReads): Promise<CreatorCollection[]> {
  const payload = await opts.get<Paginated<RawCollection>>(`/${address.toLowerCase()}/collections?is_published=true`);
  return unwrapList(payload)
    .filter((c) => !!c.contract_address)
    .map((c) => ({
      id: c.id,
      name: c.name,
      contractAddress: (c.contract_address as string).toLowerCase(),
      isPublished: c.is_published,
      isApproved: c.is_approved,
      minters: (c.minters ?? []).map((m) => m.toLowerCase()),
    }));
}

function toPublishableItem(raw: RawItem, collection: CreatorCollection, base: string): PublishableItem {
  const rarity = raw.rarity ?? "common";
  const total = Number(raw.total_supply ?? 0) || 0;
  const max = RARITY_MAX_SUPPLY[rarity.toLowerCase()] ?? 0;
  const contractAddress = (raw.contract_address ?? collection.contractAddress).toLowerCase();
  return {
    id: raw.id,
    collectionId: collection.id,
    collectionName: collection.name,
    contractAddress,
    blockchainItemId: raw.blockchain_item_id ?? "",
    name: raw.name,
    category: categoryOf(raw),
    rarity,
    thumbnail: fromContents(raw.thumbnail, raw.contents, base) || fromContents("thumbnail.png", raw.contents, base) || fromContents(raw.image ?? undefined, undefined, base),
    type: raw.type ?? "wearable",
    isPublished: raw.is_published ?? collection.isPublished,
    isApproved: raw.is_approved ?? collection.isApproved,
    totalSupply: total,
    maxSupply: max,
    remainingSupply: Math.max(0, max - total),
    createdAt: epochMillis(raw.created_at ?? raw.createdAt),
    minters: collection.minters,
  };
}

/** Upstream `isPublished`: published, approved and minted into an on-chain item index. */
export function isPublished(item: PublishableItem): boolean {
  return item.isPublished && item.isApproved && item.blockchainItemId !== "" && item.blockchainItemId != null;
}

/** Upstream `isPublishable`: published with copies left to sell. */
export function isPublishable(item: PublishableItem): boolean {
  return isPublished(item) && item.remainingSupply > 0;
}

/** Upstream `fetchCollectionItems`: the items of one collection. */
export async function fetchCollectionItems(
  collection: CreatorCollection,
  opts: BuilderInventoryReads,
): Promise<PublishableItem[]> {
  const payload = await opts.get<Paginated<RawItem>>(`/collections/${collection.id}/items`);
  return unwrapList(payload)
    .map((raw) => toPublishableItem(raw, collection, opts.base))
    .filter(opts.includeSoldOut ? isPublished : isPublishable);
}

/**
 * Upstream `fetchPublishableItems`: every listable creation, from one address-wide read with its
 * collections; falls back to one read per collection when the address-wide read fails.
 */
export async function fetchPublishableItems(address: string, opts: BuilderInventoryReads): Promise<PublishableItem[]> {
  const [collections, rawItems] = await Promise.all([
    fetchCreatorCollections(address, opts),
    opts.get<Paginated<RawItem>>(`/${address.toLowerCase()}/items`).then(unwrapList, () => null),
  ]);
  if (collections.length === 0) return [];
  if (rawItems === null) {
    const perCollection = await Promise.all(collections.map((c) => fetchCollectionItems(c, opts).catch(() => [] as PublishableItem[])));
    return perCollection.flat();
  }
  const byId = new Map(collections.flatMap((c) => [[c.id, c], [c.contractAddress, c]] as const));
  const position = new Map(collections.map((c, i) => [c.id, i]));
  return rawItems
    .flatMap((raw) => {
      const collection = raw.collection_id ? byId.get(raw.collection_id) : undefined;
      return collection ? [toPublishableItem(raw, collection, opts.base)] : [];
    })
    .filter(opts.includeSoldOut ? isPublished : isPublishable)
    .sort((a, b) => (position.get(a.collectionId) ?? 0) - (position.get(b.collectionId) ?? 0));
}
