// from: marketplace@f3956826:webapp/src/components/NamesPage/NamesPage.tsx (AssetBrowse, Section.ENS),
// webapp/src/components/AssetFilters/PriceFilter/PriceFilter.tsx (the ENS section's MANA price range)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
// RESALE NAME: the NAMEs being resold, laid out as the collectibles grid is (the design's filter-names beside the
// results bar and the shop-card grid). A resale is a secondary sale: MANA only (SHOP.md), so the cards show MANA and
// the buy happens on the NAME's token page, where a session without a web3 wallet gets the wallet and network
// guidance. The Shop's own registration is the UNIQUE NAME pill, for a NAME nobody holds yet.

import { useState } from "react";
import { useSearchParams } from "react-router";

import {
  Button,
  ChromeLink,
  EmptyState,
  GeneralSearch,
  Pager,
  SearchBar,
  ShopBrowseLayout as BrowseLayout,
  ShopFilterBar as FilterBar,
  ShopNamesFilters,
  ShopSkeletonCards,
  type ShopFilterChip as FilterChip,
} from "@dcl/one-ui";
import type { ShopClient } from "@shop/api/shop";
import { indexOutage } from "@shop/land/api";
import { SHOP_BASE } from "@shop/route-aliases";
import { useResource } from "../land/useResource";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchNameResales, NAME_SORT_LABEL, nameOf, parsePriceBound, nameResaleQueryFromSearch, nameResaleQueryToSearch, NAMES_PAGE_SIZE, type NameResaleQuery } from "@shop/names/api";
import NameCard from "./NameCard";
import gridPager from "../discovery/components/GridPager.module.css";
import "../discovery/components/browselayout.css";
import "./names.css";

const CATEGORY_HREFS = {
  wearables: `${SHOP_BASE}/items?category=wearable`,
  emotes: `${SHOP_BASE}/items?category=emote`,
  lands: `${SHOP_BASE}/lands`,
};

const SORT_OPTIONS = (Object.keys(NAME_SORT_LABEL) as NameResaleQuery["sort"][]).map((key) => ({ key, label: NAME_SORT_LABEL[key] }));

/** Why a typed MANA range can't be applied: a bound that is not an amount, or a minimum above the maximum. */
export function namePriceProblem({ minPrice, maxPrice }: { minPrice: string; maxPrice: string }): string | null {
  const min = parsePriceBound(minPrice);
  const max = parsePriceBound(maxPrice);
  if (min === null || max === null) return "Enter a MANA amount, such as 10 or 2.5.";
  if (min.wei !== null && max.wei !== null && min.wei > max.wei) return "The minimum is above the maximum.";
  return null;
}

/** A range as the URL keeps it: trimmed, and a bound of zero (which bounds nothing) dropped. */
export function normalizeNamePrice({ minPrice, maxPrice }: { minPrice: string; maxPrice: string }) {
  return { minPrice: parsePriceBound(minPrice)?.wei ? minPrice.trim() : "", maxPrice: parsePriceBound(maxPrice)?.wei ? maxPrice.trim() : "" };
}

export default function NamesBrowse({ client }: { client?: ShopClient }) {
  const [params, setParams] = useSearchParams();
  const query = nameResaleQueryFromSearch(`?${params}`);
  const [draft, setDraft] = useState(query.search);
  const [applied, setApplied] = useState(query.search);
  if (applied !== query.search) {
    // The URL moved (back button, a cleared chip): the box follows it.
    setApplied(query.search);
    setDraft(query.search);
  }
  const [filtersOpen, setFiltersOpen] = useState(false);
  // Each answer carries the search it answers, page and all, and that search on any page: the hook keeps the last
  // answer while the next loads or fails, and a page turn is told from a new search by the second.
  const key = nameResaleQueryToSearch(query);
  const search = nameResaleQueryToSearch({ ...query, page: 1 });
  const results = useResource(
    async (signal) => ({ key, search, page: await fetchNameResales(query, { client: client ?? shopClient(), signal }) }),
    [key, client],
  );

  // A price applied from the range (a handle moved step by step, a typed bound) replaces the entry: Back leaves the
  // range rather than stepping back through it.
  const update = (patch: Partial<NameResaleQuery>, options?: { replace?: boolean }) => {
    const next = { ...query, ...patch, page: patch.page ?? 1 };
    const q = new URLSearchParams(nameResaleQueryToSearch(next));
    q.set("section", "resale");
    setParams(q, options);
  };

  const outage = results.status === "error" ? indexOutage(results.error) : null;
  // Only this search's results are ever shown. While another search's are kept (a new search loading, or Try again
  // after one failed), skeletons take their place, as Items does: as many as cards were showing, so the grid keeps its
  // height, and 15 on a first load.
  const current = results.data?.key === key;
  const shown = current ? (results.data?.page ?? null) : null;
  const replaced = current ? null : (results.data?.page ?? null);
  const skeletonCount = replaced ? Math.max(replaced.results.length, 1) : 15;
  const total = shown?.total ?? 0;
  // Ready, but for another search, counts as loading: the render right after the URL changes, before the next request
  // starts, draws skeletons rather than an empty grid and a zero count.
  const loading = !current && results.status !== "error";
  // A page turn keeps the pager while the next page loads, counted from the page showing, at one place in the tree: a
  // page button keeps focus and the bar below the grid doesn't jump. A new search or filter draws none until its own
  // answer, whose count can be smaller: a page picked from the old count would land past its end. An error draws none.
  const turning = loading && results.data?.search === search;
  const paged = results.status === "error" ? null : (shown ?? (turning ? replaced : null));
  const pages = Math.max(1, Math.ceil((paged?.total ?? 0) / NAMES_PAGE_SIZE), query.page);

  const chips: FilterChip[] = [];
  if (query.search) chips.push({ key: "search", label: `“${query.search}”`, onRemove: () => update({ search: "" }) });
  if (query.minPrice || query.maxPrice)
    chips.push({ key: "price", label: `${query.minPrice || "0"} - ${query.maxPrice || "∞"} MANA`, onRemove: () => update({ minPrice: "", maxPrice: "" }) });

  return (
    <div className="shop-names-browse" data-testid="names-browse">
      <BrowseLayout
        open={filtersOpen}
        onClose={() => setFiltersOpen(false)}
        testId="names-browse-layout"
        sidebarWidth={291}
        sidebar={
          <ShopNamesFilters
            hrefs={CATEGORY_HREFS}
            linkComponent={ChromeLink}
            minPrice={query.minPrice}
            maxPrice={query.maxPrice}
            onPrice={(range) => update(range, { replace: true })}
            priceProblem={namePriceProblem}
            normalizePrice={normalizeNamePrice}
            onSale={query.onlyOnSale}
            onOnSale={(onlyOnSale) => update({ onlyOnSale })}
          />
        }
      >
        <FilterBar
          sort={query.sort}
          sortOptions={SORT_OPTIONS}
          onSort={(sort) => update({ sort: sort as NameResaleQuery["sort"] })}
          total={results.status === "error" ? null : total}
          loading={loading}
          onOpenFilters={() => setFiltersOpen(true)}
          chips={chips}
          onClearChips={() => update({ search: "", minPrice: "", maxPrice: "" })}
          search={
            <form
              role="search"
              className="shop-names-browse__search"
              onSubmit={(e) => {
                e.preventDefault();
                update({ search: draft.trim() });
              }}
            >
              <SearchBar
                label="Search NAMEs"
                placeholder="Search NAMEs"
                role="searchbox"
                value={draft}
                onValueChange={setDraft}
                onClear={() => {
                  setDraft("");
                  if (query.search) update({ search: "" });
                }}
                appearance="semiTransparent"
                viewport="responsive"
                leading={<GeneralSearch />}
              />
            </form>
          }
        />
        {outage ? (
          <div className="shop-land-note shop-land-note--warn" role="status">
            <p>NAMEs on resale cannot be shown right now. This is a delay in our index, not an empty market.</p>
            <Button size="sm" variant="secondary" onClick={results.reload}>
              Try again
            </Button>
          </div>
        ) : results.status === "error" ? (
          <div className="shop-page__error" role="alert">
            <p>The NAMEs on resale could not be loaded.</p>
            <Button size="sm" variant="secondary" onClick={results.reload}>
              Try again
            </Button>
          </div>
        ) : loading ? (
          <div className="shop-grid" aria-hidden="true">
            <ShopSkeletonCards count={skeletonCount} />
          </div>
        ) : shown && shown.results.length === 0 ? (
          <EmptyState
            appearance="shop"
            titleAs="h2"
            title={
              query.search
                ? `No NAME matching "${query.search}" is on resale${query.minPrice || query.maxPrice ? " in this price range" : ""}`
                : query.minPrice || query.maxPrice
                  ? "No NAMEs on resale in this price range"
                  : "No NAMEs are on resale right now"
            }
            subtitle="If nobody holds it yet, you can register it yourself from UNIQUE NAME."
          />
        ) : shown ? (
          <div className="shop-grid" data-testid="names-grid">
            {shown.results.map((r) => (
              <NameCard
                key={r.nft.id}
                name={nameOf(r)}
                priceWei={r.order && r.order.status === "open" ? r.order.price : null}
                href={`${SHOP_BASE}/token/${r.nft.contractAddress.toLowerCase()}/${r.nft.tokenId}`}
              />
            ))}
          </div>
        ) : null}
        {paged && paged.results.length > 0 ? (
          <Pager variant="catalogue" className={gridPager.pager} page={query.page - 1} count={pages} label="NAMEs pages" onChange={(page) => update({ page: page + 1 })} />
        ) : null}
      </BrowseLayout>
    </div>
  );
}
