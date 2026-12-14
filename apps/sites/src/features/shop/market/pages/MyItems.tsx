// from: shop@3a322cf9:app/src/pages/MyAssets.tsx (sidebar, toolbar, empty state); marketplace@f3956826:webapp/src/components/AccountPage (the /account sections);
//       catalyrst-v2 ui3/src/marketplace/pages/{MkAccountPage,MkOnSaleOnRentAccountSections,MkMyBids}.tsx
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { lazy, Suspense, useEffect, useMemo, useState, type ReactNode } from "react";
import { Link, useHref, useLinkClickHandler, useNavigate, useSearchParams } from "react-router";

import { EmptyState, ShopMyItemsView, ShopBrowseLayout as BrowseLayout, ShopFilterBar as FilterBar, ShopOpenFilters, ShopCategoryFilter as CategoryFilter, ShopFilterSection, ShopFilterSidebar, ShopInventoryFilters, ShopInventoryBids, ShopInventoryGrid, ShopInventorySkeleton, ShopInventorySearch, ShopCategoryButton, GeneralMarketplace, ShopOffer, ShopCategoryLandsIcon } from "@dcl/one-ui";
import type { SortOption } from "@shop/discovery/lib/itemsGrid";
import { CATEGORIES, SUBCAT_MAP, subCategoryLabel } from "@shop/discovery/lib/categories";
import itemsEmptyIllustration from "../../components/empty-art/items-empty.svg?url";
import salesEmptyIllustration from "../../components/empty-art/sales-empty.svg?url";
import { shopPath } from "@shop/route-pages";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { useMyStoreAccess, useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import { fetchImportable } from "../../seller/lib/import";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchBidsByAddress, fetchMyAssets, type Bid, type MyAssetsCategory } from "@shop/market/lib/api";
import { useArchivedBids } from "../store/archivedBids";
import AssetTile from "../components/AssetTile";
import BidRow from "../components/BidRow";
import { EnsureQueryClient, LoadFailure, Loading } from "../components/kit";
// From shop@2d3bf62:app/src/assets/empty/signin-empty.svg (Apache-2.0, Metaverse Holdings Ltd.).
import signInArt from "./myitems/signin-empty.svg";

export const MY_ITEMS_SECTIONS = ["wearables", "emotes", "names", "land", "bids"] as const;
export type MyItemsSection = (typeof MY_ITEMS_SECTIONS)[number];
/** The sections that are the Marketplace's, shown only with it on (market/access.tsx). */
const MARKETPLACE_SECTIONS: ReadonlySet<MyItemsSection | "creations"> = new Set(["land", "bids"]);

const SECTION_LABEL: Record<MyItemsSection, string> = { wearables: "Wearables", emotes: "Emotes", names: "Names", land: "LAND", bids: "Bids" };
const CATEGORY: Record<Exclude<MyItemsSection, "bids" | "land">, MyAssetsCategory> = { wearables: "wearable", emotes: "emote", names: "ens" };
const SORTS = [
  { key: "newest", label: "filterBar.sortNewest", server: "newest" },
  { key: "name", label: "filterBar.sortName", server: "name" },
  { key: "cheapest", label: "filterBar.sortCheapest", server: "cheapest" },
] as const satisfies readonly SortOption[];
type SortKey = (typeof SORTS)[number]["key"];
/** The sidebar's CategoryFilter keys for the sections it lists (upstream's CATEGORY_OF_SECTION). */
const CATEGORY_OF_SECTION: Partial<Record<MyItemsSection | "creations", string>> = { wearables: "wearable", emotes: "emote", names: "names" };
const SECTION_OF_CATEGORY = Object.fromEntries(Object.entries(CATEGORY_OF_SECTION).map(([section, category]) => [category, section])) as Record<string, MyItemsSection>;

/** The section a sub-category (or one of its leaves) belongs to: Head is a wearable's, Dance an emote's. */
function sectionOfSub(key: string): MyItemsSection | null {
  for (const top of CATEGORIES)
    for (const sub of top.subs ?? []) if (sub.key === key || sub.subs?.some((leaf) => leaf.key === key)) return SECTION_OF_CATEGORY[top.key] ?? null;
  return null;
}
type Status = "all" | "on_sale" | "not_for_sale";
const STATUS_LABEL: Record<Status, string> = { all: "All", on_sale: "On sale", not_for_sale: "Not for sale" };
const PAGE_SIZE = 48;

function sectionOf(raw: string | null): MyItemsSection {
  switch (raw) {
    case "emotes":
      return "emotes";
    case "ens":
    case "names":
      return "names";
    case "land":
    case "parcels":
    case "estates":
    case "on_rent":
      return "land";
    case "bids":
      return "bids";
    default:
      return "wearables";
  }
}

function ImportNudge({ address }: { address: string }) {
  const { data } = useQuery({ queryKey: ["importable", address], queryFn: () => fetchImportable(address), staleTime: 5 * 60_000, retry: false });
  const count = data?.creations.length ?? 0;
  if (count === 0) return null;
  return (
    <div className="mk-note" role="status" data-testid="shop-import-nudge">
      <p>
        {count === 1 ? "One of your creations is" : `${count} of your creations are`} still listed in MANA only. Move {count === 1 ? "it" : "them"} into the Shop so buyers can
        pay with Credits too.
      </p>
      <Link className="mk-link" to="/shop/activity?section=listings">
        Review listings
      </Link>
    </div>
  );
}

type OwnedFilters = { status: Status; rarities: string[]; subCategory: string | null; search: string; sort: SortKey };

function useOwned(address: string, section: Exclude<MyItemsSection, "bids">, f: OwnedFilters) {
  const showRarity = section === "wearables" || section === "emotes";
  const query = useInfiniteQuery({
    queryKey: ["my-assets", address, section, f.status, f.rarities, f.subCategory, f.search, f.sort],
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      const base = {
        first: PAGE_SIZE,
        skip: pageParam,
        search: f.search || undefined,
        sortBy: f.sort,
        onlyOnSale: f.status === "on_sale" || undefined,
        onlyNotOnSale: f.status === "not_for_sale" || undefined,
      };
      if (section === "land") {
        const [parcels, estates] = await Promise.all([
          fetchMyAssets(shopClient(), address, { ...base, category: "parcel" }),
          fetchMyAssets(shopClient(), address, { ...base, category: "estate" }),
        ]);
        return { items: [...parcels.assets, ...estates.assets], total: parcels.total + estates.total };
      }
      const sub = showRarity && f.subCategory ? SUBCAT_MAP[f.subCategory] : undefined;
      const res = await fetchMyAssets(shopClient(), address, {
        ...base,
        category: CATEGORY[section],
        rarities: showRarity && f.rarities.length ? f.rarities : undefined,
        wearableCategories: section === "wearables" ? sub : undefined,
        emoteCategories: section === "emotes" ? sub : undefined,
      });
      return { items: res.assets, total: res.total };
    },
    getNextPageParam: (last, pages) => {
      const loaded = pages.reduce((n, p) => n + p.items.length, 0);
      return loaded < last.total && last.items.length > 0 ? loaded : undefined;
    },
  });
  const items = useMemo(() => query.data?.pages.flatMap((p) => p.items) ?? [], [query.data]);
  const total = query.data?.pages[0]?.total ?? items.length;
  return { query, items, total };
}

function OwnedGrid({
  section,
  owned,
  onSale,
  filtered,
  onClear,
}: {
  section: Exclude<MyItemsSection, "bids">;
  owned: ReturnType<typeof useOwned>;
  onSale: boolean;
  /** A search, status, rarity or sub-category narrows the list: an empty grid is then no match, not an empty backpack. */
  filtered: boolean;
  onClear: () => void;
}) {
  const { query, items } = owned;
  const itemsPath = shopPath("items");
  const itemsHref = useHref(itemsPath);
  const openItems = useLinkClickHandler<HTMLAnchorElement>(itemsPath);
  const what = SECTION_LABEL[section].toLowerCase();
  if (query.isPending) return <ShopInventorySkeleton label={`Loading your ${what}…`} />;
  if (query.isError) return <LoadFailure error={query.error} what={`Your ${what}`} onRetry={() => void query.refetch()} />;
  return <ShopInventoryGrid empty={items.length===0} emptyArt={onSale ? salesEmptyIllustration : itemsEmptyIllustration} names={section==="names"} filtered={filtered} onClear={onClear} itemsHref={itemsHref} openItems={openItems} hasMore={query.hasNextPage} loadingMore={query.isFetchingNextPage} onLoadMore={()=>void query.fetchNextPage()}>
 {items.map(asset=><AssetTile key={asset.id} asset={asset}/>)}
 </ShopInventoryGrid>
}


export function BidsSection({ address, bidId = null }: { address: string; bidId?: string | null }) {
  const [tab, setTab] = useState<"received" | "made">("received");
  const [showArchived, setShowArchived] = useState(false);
  const archived = useArchivedBids(address);
  const navigate = useNavigate();
  const query = useQuery({ queryKey: ["bids-by-address", address], queryFn: () => fetchBidsByAddress(shopClient(), address) });
  const linked = bidId && query.data ? (query.data.received.find((b) => b.id === bidId) ?? null) : null;
  useEffect(() => {
    if (linked?.tokenId) {
      navigate(`${shopPath("tokenBids", { contractAddress: linked.contractAddress.toLowerCase(), tokenId: linked.tokenId })}?bid=${encodeURIComponent(linked.id)}`, { replace: true });
    }
  }, [linked, navigate]);
  const rows: Bid[] = useMemo(() => {
    const list = tab === "received" ? (query.data?.received ?? []) : (query.data?.made ?? []);
    if (tab === "made") return list;
    return list.filter((b) => archived.includes(b.id) === showArchived);
  }, [query.data, tab, archived, showArchived]);

  return (
    <ShopInventoryBids tab={tab} onTab={setTab} archived={showArchived} onArchived={setShowArchived} missingBid={!!bidId && !!query.data && !linked}>
      {query.isPending ? (
        <Loading label="Loading bids…" />
      ) : query.isError ? (
        <LoadFailure error={query.error} what="Your bids" onRetry={() => void query.refetch()} />
      ) : rows.length === 0 ? (
        <EmptyState appearance="shop" titleAs="h2" variant="inline" title={tab === "received" ? (showArchived ? "No archived bids" : "No bids on your items yet") : "You have not placed any bids"} data-testid="shop-empty" />
      ) : (
        <ul className="mk-list">
          {rows.map((bid) => (
            <BidRow key={bid.id} bid={bid} viewer={address} archived={archived.includes(bid.id)} />
          ))}
        </ul>
      )}
    </ShopInventoryBids>
  );
}

const CreationsSection = lazy(async () => ({ default: (await import("../../seller/pages/MyStore")).MyStoreView }));

function OwnedMain({
  address,
  section,
  filtersOpen,
  setFiltersOpen,
  renderSidebar,
  subCategory,
  onSubCategory,
}: {
  address: string;
  section: Exclude<MyItemsSection, "bids">;
  filtersOpen: boolean;
  setFiltersOpen: (v: boolean) => void;
  renderSidebar: (extra: ReactNode) => ReactNode;
  subCategory: string | null;
  onSubCategory: (key: string | null) => void;
}) {
  const [status, setStatus] = useState<Status>("all");
  const [rarities, setRarities] = useState<string[]>([]);
  const [searchInput, setSearchInput] = useState("");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState<SortKey>("newest");
  useEffect(() => {
    const id = setTimeout(() => setSearch(searchInput.trim()), 300);
    return () => clearTimeout(id);
  }, [searchInput]);
  const showRarity = section === "wearables" || section === "emotes";
  const owned = useOwned(address, section, { status, rarities, subCategory: showRarity ? subCategory : null, search, sort });
  const toggleRarity = (r: string) => setRarities((rs) => (rs.includes(r) ? rs.filter((x) => x !== r) : [...rs, r]));

  // The chip bar's Clear all clears the chips; the search is not one and stays. The empty panel's clears everything.
  const clearChips = () => {
    setStatus("all");
    setRarities([]);
    onSubCategory(null);
  };
  const clearAll = () => {
    clearChips();
    setSearchInput("");
    setSearch("");
  };
  const filtered = status !== "all" || rarities.length > 0 || !!search || (showRarity && !!subCategory);

  const chips = [
    ...(status !== "all" ? [{ key: "status", label: STATUS_LABEL[status], onRemove: () => setStatus("all") }] : []),
    ...rarities.map((r) => ({ key: `rarity-${r}`, label: r[0]!.toUpperCase() + r.slice(1), onRemove: () => toggleRarity(r) })),
    ...(showRarity && subCategory ? [{ key: "sub", label: subCategoryLabel(subCategory), onRemove: () => onSubCategory(null) }] : []),
  ];

  const filters=<ShopInventoryFilters rarities={rarities} showRarity={showRarity} onRarity={toggleRarity} status={status} onStatus={setStatus} statusLabel={STATUS_LABEL[status]}/>;
  return (
    <BrowseLayout sidebar={renderSidebar(filters)} sidebarWidth={291} open={filtersOpen} onClose={() => setFiltersOpen(false)} testId="my-items-browse">
      <ImportNudge address={address} />
      <FilterBar
        sort={sort}
        onSort={(k) => setSort(k as SortKey)}
        sortOptions={[...SORTS]}
        // A failed read has no count: "0 Items" over an outage would read as an empty backpack.
        total={owned.query.isError ? null : owned.total}
        loading={owned.query.isPending}
        query={search}
        onOpenFilters={() => setFiltersOpen(true)}
        chips={chips}
        onClearChips={clearChips}
        search={<ShopInventorySearch value={searchInput} onChange={setSearchInput} />}
      />
      <OwnedGrid section={section} owned={owned} onSale={status === "on_sale"} filtered={filtered} onClear={clearAll} />
    </BrowseLayout>
  );
}

export function MyItemsView({
  address,
  section,
  onSection,
  storeOn = true,
  bidId = null,
}: {
  address: string;
  section: MyItemsSection | "creations";
  onSection: (s: MyItemsSection | "creations") => void;
  storeOn?: boolean;
  bidId?: string | null;
}) {
  // LAND and Bids are the Marketplace's (market/access-rule.ts), for anyone signed in to My items: a bidder's own bids
  // stay reachable (to cancel them) whatever MANA it holds now. Without the rollout they show the wearables instead.
  // While the answer is pending a link to them waits, rather than mounting the wearables (and their reads) first.
  const landAccess = useMarketplaceAccess("everyone");
  const bidsAccess = landAccess;
  const access = section === "land" ? landAccess : bidsAccess;
  const shown = (section === "creations" && storeOn) || (access !== "on" && section !== "creations" && MARKETPLACE_SECTIONS.has(section)) ? "wearables" : section;
  const [filtersOpen, setFiltersOpen] = useState(false);
  const waiting = access === "pending" && section !== "creations" && MARKETPLACE_SECTIONS.has(section);
  // A sub-category filters the section it was picked in: any section change (the sidebar, the header's My Assets, a
  // ?section= link, Back) drops it, as it drops the section's other filters (OwnedMain is keyed by section).
  const [subCategory, setSubCategory] = useState<string | null>(null);
  const [subFor, setSubFor] = useState(shown);
  if (subFor !== shown) {
    setSubFor(shown);
    setSubCategory(null);
  }
  const pick = (s: MyItemsSection | "creations") => {
    setFiltersOpen(false);
    onSection(s);
  };
  // Only the shown section's group is open (CategoryFilter collapses the others), so a picked sub-category is its.
  const pickSub = (key: string | null) => {
    if (key === null || sectionOfSub(key) === shown) setSubCategory(key);
  };
  // The design's shop-filters: a section titled My Items (always open, no chevron) with the Collectibles categories
  // (Wearables and Emotes opening to their sub-categories, with no Shop All) and dcl-one's own sections after them
  // (My Creations while the store dashboard is off, whose own way in is the Shop's My Store tab; Lands and Bids with
  // the Marketplace), then Rarity and Status.
  const renderSidebar = (extra: ReactNode) => (
    <ShopFilterSidebar testId="my-items-sidebar">
      <nav aria-label="My items sections">
        <ShopFilterSection variant="filterSection" divider title="My Items" titleStyle="label">
          <CategoryFilter
            category={CATEGORY_OF_SECTION[shown] ?? ""}
            subCategory={subCategory}
            onCategory={(key) => {
              // My Items has no every-section view: the shown section pressed again (with no sub-category) stays.
              if (key === "all") return;
              const next = SECTION_OF_CATEGORY[key];
              if (!next || next === shown) return;
              // Wearables and Emotes open their sub-categories in place: the mobile drawer stays open to choose one.
              if (CATEGORIES.some((top) => top.key === key && top.subs)) onSection(next);
              else pick(next);
            }}
            onSub={pickSub}
          >
            {storeOn ? null : (
              <ShopCategoryButton icon={<GeneralMarketplace size={20} aria-hidden="true" />} selected={shown === "creations"} label="My Creations" onClick={() => pick("creations")} />
            )}
            {landAccess === "on" ? (
              <ShopCategoryButton icon={<ShopCategoryLandsIcon />} selected={shown === "land"} label="Lands" onClick={() => pick("land")} />
            ) : null}
            {bidsAccess === "on" ? (
              <ShopCategoryButton icon={<ShopOffer size={20} aria-hidden="true" />} selected={shown === "bids"} label={SECTION_LABEL.bids} onClick={() => pick("bids")} />
            ) : null}
          </CategoryFilter>
        </ShopFilterSection>
      </nav>
      {extra}
    </ShopFilterSidebar>
  );

  // Whether this session may open LAND or Bids is still being read: the page's frame with the grid's skeletons.
  if (waiting) {
    return (
      <BrowseLayout sidebar={renderSidebar(null)} sidebarWidth={291} open={filtersOpen} onClose={() => setFiltersOpen(false)} testId="my-items-browse">
        <ShopInventorySkeleton label="Loading your items…" />
      </BrowseLayout>
    );
  }
  if (shown === "creations" || shown === "bids") {
    return (
      <BrowseLayout sidebar={renderSidebar(null)} sidebarWidth={291} open={filtersOpen} onClose={() => setFiltersOpen(false)} testId="my-items-browse">
        <ImportNudge address={address} />
        <ShopOpenFilters onOpenFilters={() => setFiltersOpen(true)} />
        {shown === "creations" ? (
          <Suspense fallback={<Loading label="Loading your creations…" />}>
            <CreationsSection address={address} />
          </Suspense>
        ) : (
          <BidsSection address={address} bidId={bidId} />
        )}
      </BrowseLayout>
    );
  }
  return (
    <OwnedMain
      key={shown}
      address={address}
      section={shown}
      filtersOpen={filtersOpen}
      setFiltersOpen={setFiltersOpen}
      renderSidebar={renderSidebar}
      subCategory={subCategory}
      onSubCategory={pickSub}
    />
  );
}

export default function MyItems() {
  const { account, host, resolving } = useShopWallet();
  const [params, setParams] = useSearchParams();
  const storeOn = useMyStoreAccess(account, resolving) === "on";
  const section = params.get("section") === "creations" && !storeOn ? "creations" : sectionOf(params.get("section"));
  const onSection = (next: MyItemsSection | "creations") =>
    setParams(
      (prev) => {
        const p = new URLSearchParams(prev);
        p.set("section", next);
        return p;
      },
      { replace: true },
    );
  return (
    <EnsureQueryClient>
      {account ? (
        <ShopMyItemsView signedIn>
          <MyItemsView address={account} section={section} onSection={onSection} storeOn={storeOn} bidId={params.get("bid")} />
        </ShopMyItemsView>
      ) : (
        <ShopMyItemsView signedIn={false} signInArt={signInArt} onSignIn={host?.onSignIn} />
      )}
    </EnsureQueryClient>
  );
}
