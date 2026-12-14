// An outfit's item references: which catalogue item each one names. Ethereum and Polygon contracts can share an address,
// so a contract and an item ID can name an item on each network; the reference's network tells them apart.

import { normalizeDecimal } from "../../model/decimal";
import { catalogNetwork, type CatalogItem, type CatalogNetwork } from "./catalogItem";

/**
 * An outfit's item: contract and item ID, and its network when the outfit names it. Outfits saved before the network was
 * kept name none, and can then name two items (`resolveOutfitItem`).
 */
export type OutfitItemRef = { contractAddress: string; itemId: string; network?: CatalogNetwork };

function canonicalId(itemId: string): string {
  return normalizeDecimal(itemId) ?? itemId;
}

/** The catalogue ID a reference is read by: its contract and canonical item ID, the same for both networks' rows. */
export function outfitItemKey(ref: Pick<OutfitItemRef, "contractAddress" | "itemId">): string {
  return `${ref.contractAddress.toLowerCase()}-${canonicalId(ref.itemId)}`;
}

/** A reference's own identity: its network and catalogue ID. The two networks' items at a shared address are two references. */
export function outfitRefKey(ref: OutfitItemRef): string {
  return `${ref.network ?? "any"}:${outfitItemKey(ref)}`;
}

/** The reference naming this row, its network included; null for a row without an item ID. */
export function outfitRefOf(item: Pick<CatalogItem, "contractAddress" | "itemId" | "chainId" | "network">): OutfitItemRef | null {
  if (item.itemId == null) return null;
  const network = catalogNetwork(item);
  return { contractAddress: item.contractAddress.toLowerCase(), itemId: canonicalId(item.itemId), ...(network ? { network } : {}) };
}

/** A stored reference as the outfit gave it, or null when it names no item. A network other than these two is not kept. */
export function parseOutfitItemRef(raw: unknown): OutfitItemRef | null {
  if (raw == null || typeof raw !== "object") return null;
  const { contractAddress, itemId, network } = raw as { contractAddress?: unknown; itemId?: unknown; network?: unknown };
  if (typeof contractAddress !== "string" || typeof itemId !== "string") return null;
  return { contractAddress, itemId, ...(network === "ETHEREUM" || network === "MATIC" ? { network } : {}) };
}

/**
 * The item a reference names, among the catalogue's rows for its contract and item ID: the one on its network, or, for a
 * reference saved without one, the only one there is. Rows on both networks for a reference without one are
 * `"ambiguous"`: neither is taken, so the outfit never shows or sells the other network's item in its place.
 */
export function resolveOutfitItem(ref: OutfitItemRef, rows: readonly CatalogItem[]): CatalogItem | "ambiguous" | null {
  const key = outfitItemKey(ref);
  const named = rows.filter((r) => r.itemId != null && outfitItemKey({ contractAddress: r.contractAddress, itemId: r.itemId }) === key);
  if (ref.network) return named.find((r) => catalogNetwork(r) === ref.network) ?? null;
  if (new Set(named.map((r) => catalogNetwork(r) ?? "")).size > 1) return "ambiguous";
  return named[0] ?? null;
}

/**
 * Each reference's item, in the outfit's order: none for a reference that names no row or two, and a row once however
 * many references name it. Fewer items than references means the outfit can't be priced or bought as a whole.
 */
export function resolveOutfitItems(refs: readonly OutfitItemRef[], rows: readonly CatalogItem[]): CatalogItem[] {
  const items: CatalogItem[] = [];
  const taken = new Set<string>();
  for (const ref of refs) {
    const item = resolveOutfitItem(ref, rows);
    if (!item || item === "ambiguous") continue;
    const named = outfitRefOf(item);
    const key = named ? outfitRefKey(named) : item.id;
    if (taken.has(key)) continue;
    taken.add(key);
    items.push(item);
  }
  return items;
}
