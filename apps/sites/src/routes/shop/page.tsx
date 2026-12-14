// One /shop route = one Shop page plus the SSR data sites adds: the document head and the public
// reads the server primed into the page's query cache. The server's data is used for the first paint
// and hydration only; after that the page reads for itself (client navigations skip the server loader),
// so a price on screen is always the page's own current read, never a stale server copy.

import { useState, type ReactNode } from "react";
import { useLoaderData } from "react-router";

import { SHOP_DEFAULT_TITLE, shopDocumentTitle } from "@web-core/shop-document";
import { primeShopQuery, resetShopQueries } from "@shop/discovery/queryCache";
import type { ShopPageId } from "@shop/route-pages";

import { primeDappsFlags } from "@/data/lib/feature-flags.browser";
import { defaultShopSeo, type ShopPageData, type ShopSeo } from "@/data/lib/shop/pages";

import { absoluteUrl, publicBase, socialMeta, SCHEMA_ORG, SITE_NAME } from "../lib/social-meta";

const primed = new WeakSet<object>();

/** Seeds the page's queries from its loader data, once per loader answer, before the frame or the page reads them. */
export function primeShopPageData(data: ShopPageData | null | undefined): void {
  if (data && primed.has(data)) return;
  // The server's cache only ever holds primed answers and every document shares it, so each one starts empty, with
  // or without data of its own. A document reads its answers in the same synchronous render pass that primed them.
  if (typeof window === "undefined") resetShopQueries();
  if (!data) return;
  primed.add(data);
  for (const [key, value, at] of data.queries) primeShopQuery(key, value, at);
}

export function ShopPage({ children }: { children: ReactNode }) {
  const data = useLoaderData<ShopPageData | null>();
  useState(() => primeShopPageData(data));
  return <>{children}</>;
}

/** Pages upstream keeps out of the index beyond the private ones: the event grid (Event.tsx noindex). */
const NOINDEX: ReadonlySet<ShopPageId> = new Set<ShopPageId>(["event"]);

/**
 * The document title as upstream Shop's useSeo writes it (shop@2d3bf62 app/src/hooks/useSeo.ts):
 * `<title> | Decentraland Shop`, the Overview as its default title. Same text as the page's client-side
 * useSeo (discovery/hooks.ts shopDocumentTitle), so hydration never changes the tab title.
 */
export function shopTitle(page: ShopPageId, title: string): string {
  return page === "overview" || title === "Shop" ? SHOP_DEFAULT_TITLE : shopDocumentTitle(title);
}

const SHOP_SITE_NAME = "Decentraland Shop";

/** An item's or a token's page is a product card. */
const PRODUCT: ReadonlySet<ShopPageId> = new Set<ShopPageId>(["itemDetail", "tokenDetail"]);

/** The Shop as a site, on its overview: what upstream Shop's index.html declared for agents and search engines. */
function shopWebsite(seo: ShopSeo, base: string | undefined): object {
  const decentraland = { name: "Decentraland", url: absoluteUrl(base, "/") };
  return {
    "@context": SCHEMA_ORG,
    "@type": "WebSite",
    name: SHOP_SITE_NAME,
    url: seo.canonical,
    description: seo.description,
    isPartOf: { "@type": "WebSite", ...decentraland },
    publisher: { "@type": "Organization", ...decentraland },
  };
}

/**
 * The head of a Shop page, the loader's when it ran on the server, else the page's defaults: the
 * full link-preview card. An item or token with a thumbnail is a small card, as decentraland.org's;
 * a page without its own image shows the shared one large. Item and token cards carry the site name
 * "Decentraland", as decentraland.org's do; every other page carries the Shop's own.
 */
export function shopMeta(page: ShopPageId) {
  return ({ loaderData, matches }: { loaderData?: unknown; matches?: Parameters<typeof publicBase>[0] }) => {
    const seo = (loaderData as ShopPageData | null | undefined)?.seo ?? defaultShopSeo(page);
    const noindex = seo.noindex || NOINDEX.has(page);
    const product = PRODUCT.has(page);
    return socialMeta({
      title: shopTitle(page, seo.title),
      description: seo.description,
      image: seo.image,
      smallImage: !seo.largeImage,
      url: noindex ? undefined : seo.canonical,
      type: product ? "product" : "website",
      siteName: product ? SITE_NAME : SHOP_SITE_NAME,
      noindex,
      jsonLd: page === "overview" && !noindex && seo.canonical ? [shopWebsite(seo, publicBase(matches ?? []))] : undefined,
      extra: [{ property: "og:locale", content: "en_US" }],
    });
  };
}

/** Shop documents carry the visitor's session in their head (root data), so they are private. The cart's shared document (shared-cart.ts) sets its own headers. */
export function shopHeaders({ loaderHeaders, parentHeaders }: { loaderHeaders: Headers; parentHeaders: Headers }): Headers {
  const headers = new Headers(parentHeaders);
  headers.set("Cache-Control", loaderHeaders.get("Cache-Control") ?? "private, no-store");
  return headers;
}

/**
 * Client navigations never wait on the server: the Shop page fetches its own data. They do wait (briefly, once per
 * document) for the rollout flags a server render would have carried, so a Shop reached by a link takes the same
 * branches as one loaded directly.
 */
export async function shopClientLoader(): Promise<null> {
  await primeDappsFlags();
  return null;
}
