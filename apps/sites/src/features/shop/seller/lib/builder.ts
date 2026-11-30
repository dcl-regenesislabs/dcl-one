import type { ShopSigner } from "@shop/api/signer";
import type { BuilderInventoryReads } from "@shop/market/publishableInventory";
import { catalystBase } from "@web-core/catalyst/client";

export function builderInventoryReads(opts: {
  signer: ShopSigner;
  base?: string;
  fetchImpl?: typeof fetch;
  includeSoldOut?: boolean;
}): BuilderInventoryReads {
  const base = `${catalystBase(opts.base)}/builder-api/v1`;
  return {
    base,
    includeSoldOut: opts.includeSoldOut,
    async get<T>(path: string): Promise<T> {
      const url = `${base}${path}`;
      const signPath = new URL(url, "http://shop.invalid").pathname;
      const headers = { accept: "application/json", ...(await opts.signer.sign("GET", signPath, {})) };
      const res = await (opts.fetchImpl ?? fetch)(url, { method: "GET", headers });
      if (!res.ok) throw new Error(`builder-server ${res.status}: ${await res.text()}`);
      const json = (await res.json()) as { ok?: boolean; data?: T } | T;
      return (json as { data?: T }).data ?? (json as T);
    },
  };
}
