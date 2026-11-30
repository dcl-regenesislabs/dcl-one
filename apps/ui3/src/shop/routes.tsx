// from: shop@94584a5c:app/src/App.tsx (the route table, AliasRedirect, RenamedPathRedirect)
import { lazy, Suspense, useMemo, type ComponentType, type ReactNode } from "react";
import { Navigate, useLocation, useParams, useRoutes, type RouteObject } from "react-router";

import { Spinner } from "@dcl/one-ui";
import { SHOP_ALIASES, resolveShopAliasTarget, type ShopAlias } from "@shop/route-aliases";
import { SHOP_ROUTES, type ShopPageId } from "@shop/route-pages";

export { SHOP_ALIASES, SHOP_BASE, aliasTarget, renamedTarget, resolveShopAlias } from "@shop/route-aliases";
export type { ShopAlias } from "@shop/route-aliases";

export { shopPath } from "@shop/route-pages";
export type { ShopPageId } from "@shop/route-pages";

export type ShopPage = (typeof SHOP_ROUTES)[number] & ReturnType<typeof view>;

function view(module: string, exportName = module.replace(/^.*\//, "").replace(/\.tsx$/, "")) {
  return { module, exportName };
}

const PAGE_VIEWS = {
  overview: view("./pages/Overview.tsx"),
  items: view("./pages/Items.tsx"),
  event: view("./pages/Event.tsx"),
  itemDetail: view("./pages/ItemDetail.tsx", "ItemDetailRoute"),
  tokenDetail: view("./pages/ItemDetail.tsx", "ItemDetailRoute"),
  collection: view("./pages/Collection.tsx"),
  creator: view("./pages/Creator.tsx"),
  outfitStudioManage: view("./pages/OutfitStudio.tsx"),
  outfitStudioNew: view("./pages/OutfitStudio.tsx"),
  outfitStudioEdit: view("./pages/OutfitStudio.tsx"),
  outfitDetail: view("./pages/OutfitDetail.tsx"),
  storeSettings: view("./pages/StoreSettings.tsx"),
  myItems: view("./pages/MyItems.tsx"),
  myStore: view("./pages/MyStore.tsx"),
  myFavorites: view("./pages/MyFavorites.tsx"),
  favoriteList: view("./pages/FavoriteList.tsx"),
  activity: view("./pages/Activity.tsx"),
  cart: view("./pages/Cart.tsx"),
  credits: view("./pages/Credits.tsx"),
  success: view("./pages/Success.tsx"),
  lands: view("./pages/Lands.tsx"),
  names: view("./pages/Names.tsx"),
  account: view("./pages/Account.tsx"),
  settings: view("./pages/Settings.tsx"),
  rankings: view("./pages/Rankings.tsx"),
  tokenSell: view("./pages/TokenSell.tsx"),
  tokenCancel: view("./components/RemoveListingModal.tsx"),
  tokenTransfer: view("./pages/TokenTransfer.tsx"),
  tokenBid: view("./pages/TokenBid.tsx"),
  tokenBids: view("./workflows/AcceptBid.tsx"),
  tokenManage: view("./pages/TokenManage.tsx"),
  tokenRent: view("./pages/TokenRent.tsx"),
  tokenBuyStatus: view("./pages/BuyStatus.tsx"),
  itemBid: view("./pages/TokenBid.tsx"),
  itemBuyStatus: view("./pages/BuyStatus.tsx"),
  notFound: view("./pages/NotFound.tsx"),
} satisfies Record<ShopPageId, ReturnType<typeof view>>;

export const SHOP_PAGES: readonly ShopPage[] = SHOP_ROUTES.map((route) => ({ ...route, ...PAGE_VIEWS[route.id] }));

export type ShopRouteOptions = {
  pages?: Partial<Record<ShopPageId, ComponentType>>;
  contracts?: { land: string; estate: string };
  iapMode?: () => boolean;
  fallback?: ReactNode;
};

type PageModule = { default?: ComponentType; [name: string]: unknown };

const MODULES = import.meta.glob<PageModule>([
  "./pages/*.tsx",
  "./workflows/*.tsx",
  "./components/RemoveListingModal.tsx",
  "!./**/*.stories.tsx",
  "!./**/*.test.tsx",
]);

function ShopPlaceholder({ title }: { title: string }) {
  return (
    <section className="shop-placeholder" role="status" aria-label={title}>
      <h1>{title}</h1>
      <p>This page is moving into the Shop.</p>
    </section>
  );
}

const lazyCache = new Map<string, ComponentType>();

export function shopPageComponent(page: ShopPage, modules: Record<string, () => Promise<PageModule>> = MODULES): ComponentType {
  const key = `${page.module}#${page.exportName}#${page.title}`;
  const cached = modules === MODULES ? lazyCache.get(key) : undefined;
  if (cached) return cached;
  const load = modules[page.module];
  const Component = load
    ? lazy(async () => {
        const mod = await load();
        const found = (mod.default ?? mod[page.exportName]) as ComponentType | undefined;
        return { default: found ?? (() => <ShopPlaceholder title={page.title} />) };
      })
    : () => <ShopPlaceholder title={page.title} />;
  if (modules === MODULES) lazyCache.set(key, Component);
  return Component;
}

function AliasRoute({ alias, opts }: { alias: ShopAlias; opts: ShopRouteOptions }) {
  const params = useParams();
  const { search, hash } = useLocation();
  const target = resolveShopAliasTarget(alias, params as Record<string, string>, search, hash, opts);
  return target ? <Navigate to={target} replace /> : <ShopPlaceholder title="Not found" />;
}

export function shopRouteObjects(opts: ShopRouteOptions = {}, modules?: Record<string, () => Promise<PageModule>>): RouteObject[] {
  const fallback = opts.fallback ?? (
    <div className="page-loading" aria-busy="true">
      <Spinner variant="light" size={24} />
    </div>
  );
  const routes: RouteObject[] = [];
  for (const alias of SHOP_ALIASES) {
    const element = <AliasRoute alias={alias} opts={opts} />;
    routes.push(alias.from === "" ? { index: true, element } : { path: alias.from, element });
  }
  for (const p of SHOP_PAGES) {
    const Page = opts.pages?.[p.id] ?? shopPageComponent(p, modules);
    let element: ReactNode = (
      <Suspense fallback={fallback}>
        <Page />
      </Suspense>
    );
    if (p.id === "credits" && opts.iapMode) element = <IapGate iapMode={opts.iapMode}>{element}</IapGate>;
    routes.push({ path: p.path, element });
  }
  return routes;
}

function IapGate({ iapMode, children }: { iapMode: () => boolean; children: ReactNode }) {
  return iapMode() ? <Navigate to="/shop/overview" replace /> : <>{children}</>;
}

export function ShopRoutes(props: ShopRouteOptions) {
  const { contracts, iapMode, fallback, pages } = props;
  const routes = useMemo(() => shopRouteObjects({ contracts, iapMode, fallback, pages }), [contracts, iapMode, fallback, pages]);
  return useRoutes(routes);
}
