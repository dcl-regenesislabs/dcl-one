import type { ShopClient } from "../../api/shop";

/** Read IDs in batches of 50. Each caller indexes the returned rows by its own identifier. */
export async function catalogRowsByIds<T>(client: ShopClient, ids: string[], signal?: AbortSignal): Promise<T[]> {
  const chunks: string[][] = [];
  for (let i = 0; i < ids.length; i += 50) chunks.push(ids.slice(i, i + 50));
  const pages = await Promise.all(chunks.map(async chunk => {
    // Room for two rows per ID: Ethereum and Polygon contracts can share an address, so one ID can have a row on each network.
    const response = await client.catalog.items<{ data?: T[] }>({ first: chunk.length * 2, id: chunk }, signal ? { signal } : undefined);
    return response.data ?? [];
  }));
  return pages.flat();
}

/**
 * One row per key, the first the catalogue lists. For callers that show one item per ID: an ID with a row on each network
 * keeps the row a read of one row per ID returned.
 */
export function firstRowPerKey<T>(rows: readonly T[], keyOf: (row: T) => string): Map<string, T> {
  const byKey = new Map<string, T>();
  for (const row of rows) {
    const key = keyOf(row);
    if (!byKey.has(key)) byKey.set(key, row);
  }
  return byKey;
}
