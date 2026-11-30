// from: shop@94584a5c:app/src/lib/searchClear.ts
// Clearing a search drops its query and returns to the first page of the current filters.

import { SHOP_BASE } from "@shop/route-aliases";

const RESULTS = `${SHOP_BASE}/items`;

export function clearedSearchUrl(pathname: string, search: string): string | null {
  if (pathname !== RESULTS) return null;
  const params = new URLSearchParams(search);
  if (!params.has("q")) return null;
  params.delete("q");
  params.delete("page");
  const rest = params.toString();
  return rest ? `${RESULTS}?${rest}` : RESULTS;
}
