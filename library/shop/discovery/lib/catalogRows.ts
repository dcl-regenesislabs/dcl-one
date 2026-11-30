import type { ShopClient } from "../../api/shop";

/** Read IDs in batches of 50. Each caller indexes the returned rows by its own identifier. */
export async function catalogRowsByIds<T>(client: ShopClient, ids: string[], signal?: AbortSignal): Promise<T[]> {
  const chunks: string[][] = [];
  for (let i = 0; i < ids.length; i += 50) chunks.push(ids.slice(i, i + 50));
  const pages = await Promise.all(chunks.map(async chunk => {
    const response = await client.catalog.items<{ data?: T[] }>({ first: chunk.length, id: chunk }, signal ? { signal } : undefined);
    return response.data ?? [];
  }));
  return pages.flat();
}
