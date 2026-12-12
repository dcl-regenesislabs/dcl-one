// from: shop@2d3bf62:app/src/pages/Assets.tsx, app/src/pages/Assets.styles.ts, app/src/styles/grid.styles.ts,
//       app/src/components/EmptyState/EmptyState.tsx, app/src/assets/empty/search-empty.svg (./assets);
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/browse`), webapp/src/modules/item/actions.ts (FETCH_ITEMS_REQUEST)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { useEffect, useMemo, useState } from "react";
import { Navigate, useNavigate, useSearchParams } from "react-router";

import { Button, Pager, ShopSkeletonCards, ShopBrowseLayout as BrowseLayout, ShopFilterBar as FilterBar, type ShopFilterChip as FilterChip, ShopLoadMore as LoadMore, ShopIndexNotice as IndexNotice, useInfiniteShopQuery, useShopQuery, ShopCatalogueFilters as Filters, ChromeLink } from "@dcl/one-ui";
import { SHOP_BASE } from "@shop/route-aliases";
import AssetCard from "../components/AssetCard";
import { type FilterStatus } from "@shop/discovery/lib/itemsGrid";
import { useCollectionName, useCreatorNames } from "../components/filterNames";

import { indexUnavailable, type IndexFreshness } from "@shop/discovery/freshness";
import { useMarketplace, useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import { isIapMode } from "@dcl/one-ui/apps/shop/iap";
import { useShopFlags } from "@dcl/one-ui/apps/shop/flags";
import { useListingsFreshness, useSeo } from "../catalogue-document";
import { useScrollTopOnChange, useUrlFilters } from "../navigation";
import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { dealsRequestedIn, defaultSortFor, emoteFilterBindings, ITEMS_PAGE_SIZE, itemsFilterDefaults, itemsGrid, itemsQuery } from "../lib/itemsGrid";
import { itemsPageIndex, itemsPageRequest, type ItemsFilterState } from "@shop/discovery/lib/itemsGrid";
import { peekShopQuery } from "@shop/discovery/queryCache";
import { listingKey } from "@shop/discovery/lib/listingKey";
import { RARITIES, rarityLabel } from "@shop/discovery/lib/rarity";
import { NAMES_ROUTE } from "@shop/discovery/lib/routes";
import searchEmpty from "./assets/search-empty.svg?url";
import gridPager from "../components/GridPager.module.css";
import "../components/browselayout.css";
import "./items.css";
import { shopReads } from "@/data/lib/shop/reads";

const SEO_TITLE = "Browse Collectibles";
const seoSearchTitle = (query: string) => `Search results for “${query}”`;
const EMPTY_SEARCH_BEFORE = "We couldn't find any results for “";
const EMPTY_SEARCH_AFTER = "”. Try a different search or explore the Shop.";

function pageParams(params: URLSearchParams, page: number): URLSearchParams {
  const next = new URLSearchParams(params);
  if (page === 0) next.delete("page");
  else next.set("page", String(page + 1));
  return next;
}

export type ItemsProps = {
  contracts?: string[];
  itemIds?: string[];
  hideNames?: boolean;
  seo?: { title?: string };
  lockStatus?: FilterStatus;
  paginated?: boolean;
};

export default function Items({ contracts, itemIds, hideNames = false, seo, lockStatus, paginated = true }: ItemsProps = {}) {
  const [searchParams, setSearchParams] = useSearchParams();
  const navigate = useNavigate();
  const { rawQuery, q } = itemsQuery(searchParams);
  useSeo({ title: seo?.title ?? (rawQuery ? seoSearchTitle(rawQuery) : SEO_TITLE) });

  const flags = useShopFlags();
  const marketplace = useMarketplace("mana");
  // The grid's resale results follow the `mana` audience: wait for it before fetching them on a cold navigation.
  const marketplaceAccess = useMarketplaceAccess("mana");
  // NAME resales settle on Ethereum, which only a web3 wallet can pay gas on.
  const nameResaleAccess = useMarketplaceAccess("web3");
  const dealsRequested = dealsRequestedIn(searchParams, flags.creatorSales);
  const filterDefaults = useMemo(() => ({ ...itemsFilterDefaults(q, dealsRequested), ...(paginated ? { page: null } : {}) }), [dealsRequested, paginated, q]);
  const [filterState, patchFilters] = useUrlFilters(filterDefaults);
  const setFilters = (patch: Partial<ItemsFilterState>) => patchFilters(paginated ? { ...patch, page: null } : patch);
  const page = paginated ? itemsPageIndex(searchParams) : 0;
  const { subCategory, rarities, priceMin, priceMax, smart } = filterState;
  const { defaultStatus, deals, category, status, isUnified, min, max, bodyShape, listingType, wearableGenders, creators, collection, sortOptions, sortOption, key, fetchPage } = itemsGrid(filterState, q, flags.creatorSales, { contracts, itemIds, hideNames, lockStatus, marketplace });
  const emoteFilters = emoteFilterBindings(category, filterState, setFilters);
  useScrollTopOnChange(`${category}:${subCategory ?? ""}:${page}`);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const creatorNames = useCreatorNames(creators);
  const collectionName = useCollectionName(collection);

  const request = itemsPageRequest(key, page);
  // The public loader already knows the primary results. Keep them visible during hydration,
  // but on a cold navigation wait for the session before asking which listings to show.
  const waitingForAccess = marketplaceAccess === "pending" && isUnified && request.key !== null && peekShopQuery(request.key, Infinity) === undefined;
  const numbered = useShopQuery(request.key, (signal) => fetchPage(request.skip, shopReads(signal)), { enabled: paginated && !waitingForAccess, keepPrevious: true });
  const infinite = useInfiniteShopQuery<CatalogItem, { freshness: IndexFreshness | null }>(key, (skip, signal) => fetchPage(skip, shopReads(signal)), { enabled: !paginated && !waitingForAccess });
  const grid = paginated
    ? {
        ...numbered,
        items: numbered.isPlaceholder ? [] : (numbered.data?.items ?? []),
        total: numbered.data?.total ?? 0,
        meta: numbered.isPlaceholder ? undefined : numbered.data?.meta,
      }
    : infinite;

  const pages = Math.max(1, Math.ceil(grid.total / ITEMS_PAGE_SIZE));
  const currentPage = paginated && numbered.data && !numbered.isPlaceholder ? Math.min(page, pages - 1) : page;
  const correctingPage = currentPage !== page;
  const showSkeletons = waitingForAccess || grid.isLoading || grid.isPlaceholder || correctingPage;
  useEffect(() => {
    if (!paginated) return;
    const value = currentPage === 0 ? null : String(currentPage + 1);
    if (searchParams.get("page") === value) return;
    setSearchParams(pageParams(searchParams, currentPage), { replace: true });
  }, [currentPage, paginated, searchParams, setSearchParams]);

  const pickPage = (nextPage: number) => {
    if (nextPage === page) return;
    setSearchParams(pageParams(searchParams, nextPage));
  };

  const listingsFreshness = useListingsFreshness(isUnified && category !== "names");

  // How many cards the grid last showed, at most one page (see skeletonCount). Kept in state, set once the grid has
  // settled, rather than written during render; declared before the early return, as every hook.
  const [shownCount, setShownCount] = useState(0);
  const settledCount = showSkeletons ? null : Math.min(grid.items.length, ITEMS_PAGE_SIZE);
  useEffect(() => {
    if (settledCount !== null) setShownCount(settledCount);
  }, [settledCount]);
  // NAMEs: the resale browse for a visitor with the Marketplace (NAME resale is its), else the claim page; while the
  // access is unread nothing is sent anywhere.
  if (category === "names") {
    if (nameResaleAccess === "pending") return null;
    return <Navigate to={nameResaleAccess === "on" ? `${NAMES_ROUTE}?section=resale` : NAMES_ROUTE} replace />;
  }

  const pickCategory = (key: string) => setFilters({ category: key, subCategory: null, ...emoteFilters.resetFor(key) });
  const toggleRarity = (r: string) => setFilters({ rarities: rarities.includes(r) ? rarities.filter((x) => x !== r) : [...rarities, r] });
  const clearFilters = () => setFilters(filterDefaults);

  const chips: FilterChip[] = [];
  if (status !== "not_for_sale" && (min != null || max != null)) chips.push({ key: "price", label: t("filter.price"), onRemove: () => setFilters({ priceMin: "", priceMax: "" }) });
  for (const r of RARITIES) if (rarities.includes(r)) chips.push({ key: `rarity-${r}`, label: rarityLabel(r), onRemove: () => toggleRarity(r) });
  if (wearableGenders) chips.push({ key: "bodyShape", label: t(`itemDetail.gender${bodyShape[0]!.toUpperCase()}${bodyShape.slice(1)}`), onRemove: () => setFilters({ bodyShape: "all" }) });
  if (isUnified && listingType) chips.push({ key: "listingType", label: t(`filter.${listingType}`), onRemove: () => setFilters({ listingType: "all" }) });
  for (const a of creators) chips.push({ key: `creator-${a}`, label: creatorNames[a]!, onRemove: () => setFilters({ creators: creators.filter((x) => x !== a) }) });
  if (collection) chips.push({ key: "collection", label: collectionName!, onRemove: () => setFilters({ collection: "" }) });
  if (smart) chips.push({ key: "smart", label: t("filter.smart"), onRemove: () => setFilters({ smart: false }) });
  chips.push(...emoteFilters.chips);
  if (deals) chips.push({ key: "deals", label: t("filter.deals"), onRemove: () => setFilters({ deals: false, sort: defaultSortFor(!!q, false) }) });
  if (!lockStatus && status !== defaultStatus)
    chips.push({
      key: "status",
      label: status === "all" ? t("filter.statusAll") : status === "on_sale" ? t("filter.onSale") : t("filter.notForSale"),
      onRemove: () => setFilters({ status: defaultStatus }),
    });

  const unavailable = indexUnavailable(grid.error);
  // While a filter's results load over the previous ones, as many skeletons as cards were showing, up to a page
  // (upstream's gridSkeletonCount reads them from the kept page): the grid keeps its height instead of collapsing to
  // one card. The kept page is hidden during a placeholder, so the count is remembered above.
  const skeletonCount = grid.isPlaceholder ? Math.max(shownCount, 1) : 15;

  return (
    <div className="shop-page shop-items" data-testid="items-page">
      <BrowseLayout
        open={filtersOpen}
        onClose={() => setFiltersOpen(false)}
        sidebarWidth={291}
        sidebar={
          <Filters
            category={category}
            subCategory={subCategory}
            onCategory={pickCategory}
            // The LAND page is a Marketplace page (its route's MarketplaceGate) and, as the Shop's LAND tab, not offered in
            // the iOS web view: its row only where both let the visitor through.
            landsHref={marketplace && !isIapMode() ? `${SHOP_BASE}/lands` : undefined}
            linkComponent={ChromeLink}
            onSub={(v) => setFilters({ subCategory: v })}
            priceMin={priceMin}
            priceMax={priceMax}
            onPriceMin={(v) => setFilters({ priceMin: v })}
            onPriceMax={(v) => setFilters({ priceMax: v })}
            rarities={rarities}
            onToggleRarity={toggleRarity}
            bodyShape={bodyShape}
            onBodyShape={category !== "emote" ? (v) => setFilters({ bodyShape: v }) : undefined}
            listingType={listingType ?? "all"}
            onListingType={isUnified && marketplace ? (v) => setFilters({ listingType: v }) : undefined}
            status={status}
            onStatus={(s) => setFilters({ status: s })}
            hideStatus={!!lockStatus}
            hidePrice={status === "not_for_sale"}
            hideNames={hideNames}
            smart={smart}
            onSmart={(v) => setFilters({ smart: v })}
            {...emoteFilters.props}
            deals={deals}
            onDeals={flags.creatorSales ? (v) => setFilters({ deals: v, sort: defaultSortFor(!!q, v) }) : undefined}
          />
        }
      >
        <FilterBar
          sort={sortOption.key}
          sortOptions={sortOptions}
          onSort={(v) => setFilters({ sort: v })}
          total={grid.error ? null : grid.total}
          loading={showSkeletons}
          query={rawQuery}
          onOpenFilters={() => setFiltersOpen(true)}
          chips={chips}
          onClearChips={clearFilters}
        />
        {unavailable ? <IndexNotice freshness={unavailable} what={t("collection.breadcrumb")} onRetry={grid.refetch} /> : <IndexNotice freshness={grid.meta?.freshness ?? listingsFreshness} what={t("collection.breadcrumb")} />}
        {grid.error && !unavailable ? (
          <div className="shop-page__error" role="alert" data-testid="browse-error">
            <p>{t("assets.loadError")}</p>
            <Button variant="secondary" size="sm" onClick={grid.refetch}>
              {t("loadMore.retry")}
            </Button>
          </div>
        ) : null}
        {!showSkeletons && !grid.error && grid.items.length === 0 ? (
          <div className="shop-items__empty" data-testid="browse-empty">
            <img className="shop-items__empty-art" src={searchEmpty} alt="" aria-hidden />
            <div className="shop-items__empty-text">
              <p className="shop-items__empty-title">{t("assets.empty.title")}</p>
              <p className="shop-items__empty-body">
                {rawQuery ? (
                  <>
                    {EMPTY_SEARCH_BEFORE}
                    <b>{rawQuery}</b>
                    {EMPTY_SEARCH_AFTER}
                  </>
                ) : (
                  t("assets.empty.filters")
                )}
              </p>
            </div>
            <button type="button" className="shop-items__empty-cta" onClick={() => navigate(`${SHOP_BASE}/overview`)}>
              {t("assets.empty.cta")}
            </button>
          </div>
        ) : unavailable ? null : (
          <>
            <div className="shop-grid" data-testid="grid">
              {showSkeletons ? (
                <ShopSkeletonCards count={skeletonCount} />
              ) : (
                <>
                  {grid.items.map((item, i) => (
                    <AssetCard key={listingKey(item)} item={item} mode={isUnified ? "shop" : "view"} source="grid" position={i} />
                  ))}
                  {!paginated && infinite.isFetchingNextPage ? <ShopSkeletonCards count={6} /> : null}
                </>
              )}
            </div>
            {!paginated ? <LoadMore hasNextPage={infinite.hasNextPage} isFetching={infinite.isFetchingNextPage} isError={infinite.isFetchNextPageError} onLoadMore={infinite.fetchNextPage} /> : null}
          </>
        )}
        {paginated && !correctingPage ? <Pager variant="catalogue" className={gridPager.pager} previousLabel={t("overview.previous")} nextLabel={t("overview.next")} page={page} count={Math.max(pages, page + 1)} label={t("overview.carouselPages", { title: t("nav.collectibles") })} onChange={pickPage} /> : null}
      </BrowseLayout>
    </div>
  );
}
