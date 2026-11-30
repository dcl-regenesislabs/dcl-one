import { lazy, Suspense, type ComponentType } from "react";
import { Navigate, useLocation, useParams, type RouteObject } from "react-router";
import { Spinner } from "@dcl/one-ui";
import { SHOP_ALIASES, resolveShopAliasTarget, type ShopAlias } from "@shop/route-aliases";

import { landAliasOptions } from "@/core/lib/shop/land-redirects";

const modules = import.meta.glob<ComponentType>(["../routes/shop.*.tsx", "!../routes/shop._index.tsx", "!../routes/*.test.*"], { import: "default" });

/** Flat route names use a trailing underscore to escape layout nesting and a dollar sign for params. */
export function shopRoutePattern(file: string): string {
  return file.slice(file.lastIndexOf("/shop.") + 6, -4).split(".").map((segment) => {
    const name = segment.replace(/_$/, "");
    return name === "$" ? "*" : name.replace(/^\$/, ":");
  }).join("/");
}

function NativeAlias({ alias }: { alias: ShopAlias }) {
  const { search, hash } = useLocation();
  const params = useParams();
  const target = resolveShopAliasTarget(alias, params as Record<string, string>, search, hash, landAliasOptions());
  return target ? <Navigate to={target} replace /> : <section className="shop-placeholder" role="status" aria-label="Not found"><h1>Not found</h1><p>This page is moving into the Shop.</p></section>;
}

const loading = <div className="page-loading" aria-busy="true"><Spinner variant="light" size={24} /></div>;

export const nativeShopPages: RouteObject[] = [
  ...SHOP_ALIASES.filter((alias) => alias.from).map((alias) => ({ path: alias.from, element: <NativeAlias alias={alias} /> })),
  ...Object.entries(modules).map(([file, load]) => {
    const Page = lazy(async () => ({ default: await load() }));
    return { path: shopRoutePattern(file), element: <Suspense fallback={loading}><Page /></Suspense> };
  }),
];
