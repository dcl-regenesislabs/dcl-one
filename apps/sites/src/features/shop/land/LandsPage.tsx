// from: marketplace@3bf3662f:webapp/src/components/LandsPage/LandsPage.tsx, webapp/src/components/AssetBrowse/
// {AssetBrowse.tsx,AssetBrowse.css,MapBrowse/MapBrowse.tsx,MapTopbar/MapTopbar.tsx}, webapp/src/components/
// AssetTopbar/AssetTopbar.tsx, webapp/src/components/Vendor/NFTSidebar (the LAND categories), webapp/src/
// components/AssetFilters/{AssetFilters.tsx,LandStatusFilter,PriceFilter,EstateSizeFilter,RentalPeriodFilter,
// LocationFilter}/*.tsx, webapp/src/modules/ui/browse (the LAND section), webapp/src/components/AssetList/
// AssetList.tsx (infinite scroll)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useLocation, useNavigate, useSearchParams } from "react-router";

import { Button, EmptyState, GeneralGrid, GeneralMapPin, GeneralSearch, SearchBar, ShopCardSkeleton, ShopFilterBar, ShopLandFilters } from "@dcl/one-ui";
import type { ShopClient } from "@shop/api/shop";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { chainLabel, gasTokenSymbol } from "@shop/model/chain";
import { reasonText } from "@shop/payment/copy";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import {
  fetchLandNfts,
  fetchOwnedLand,
  indexOutage,
  LAND_SORT_LABEL,
  landFiltersFromSearch,
  landFiltersToSearch,
  landParcels,
  landSortsFor,
  LAND_PAGE_SIZE,
  type NftResult,
  type LandFilters,
} from "@shop/land/api";
import { landChainId } from "@/data/lib/shop/land-chain";
import LandCard from "./LandCard";
import { LAND_CHIP_RESET, landChips } from "./landChips";
import { daysByPeriod, PERIOD_LABEL, PERIOD_OPTIONS } from "@shop/land/rentalTerms";
import LandManaModal from "./LandManaModal";
import LandManaNotice from "./LandManaNotice";
import LandMap from "./LandMap";
import MapGridAge from "./MapGridAge";
import { nearestTile } from "@shop/land/tiles";
import { fetchTiles, MapNotReadyError, type TilesResult } from "./tiles";
import { peekShopQuery } from "@shop/discovery/queryCache";
import { useResource } from "./useResource";
import "./land.css";
import "./lands.css";


export type LandsPageProps = {
  client?: ShopClient;
  loadTiles?: (signal: AbortSignal) => Promise<TilesResult>;
};

export function LandWalletNotice() {
  const { session, host } = useShopWallet();
  if (session.kind === "web3") return null;
  const chainId = landChainId();
  return (
    <div className="shop-land-note shop-land-note--warn shop-lb-note" role="note">
      <p>
        {reasonText("landOrRental")} Buying or renting LAND needs a web3 wallet holding MANA on {chainLabel(chainId)}, and some{" "}
        {gasTokenSymbol(chainId)} there to pay the network fee.
      </p>
      {session.kind === "signedOut" ? (
        host?.onSignIn ? (
          <Button size="sm" onClick={() => host.onSignIn?.()}>
            Sign in with a wallet
          </Button>
        ) : null
      ) : host?.onConnectWallet ? (
        <Button size="sm" onClick={() => host.onConnectWallet?.()}>
          Connect a wallet
        </Button>
      ) : null}
    </div>
  );
}

const landsListingKey = (listKey: string) => ["land-nfts", listKey] as const;

const landsListKey = (filters: LandFilters, owner: string | null) => `${landFiltersToSearch({ ...filters, page: 1 })}|${owner ?? ""}`;

function landsFiltersFromParams(params: URLSearchParams): LandFilters {
  const q = new URLSearchParams(params);
  if (q.get("onlyOnRent") !== "true") {
    if (q.get("onlyOnSale") === "true") q.delete("onlyOnSale");
    else q.set("onlyOnSale", "false");
  }
  q.delete("isMap");
  q.delete("owned");
  return landFiltersFromSearch(`?${q}`);
}

export function landsSearch(f: LandFilters): URLSearchParams {
  const q = new URLSearchParams(landFiltersToSearch(f));
  if (f.status === "all" || f.status === "unlisted") q.delete("onlyOnSale");
  if (f.status === "sale") q.set("onlyOnSale", "true");
  return q;
}

/** Figma `segmented-switch-icon` (map view): the grid and the map, the shown one on a white pill. */
function ViewToggle({ isMap, onChange }: { isMap: boolean; onChange(isMap: boolean): void }) {
  return (
    <div className="shop-lb-toggle" role="group" aria-label="View">
      <button type="button" aria-label="Grid" title="Grid" aria-pressed={!isMap} onClick={() => onChange(false)}>
        <GeneralGrid size={20} aria-hidden="true" />
      </button>
      <button type="button" aria-label="Map" title="Map" aria-pressed={isMap} onClick={() => onChange(true)}>
        <GeneralMapPin size={20} aria-hidden="true" />
      </button>
    </div>
  );
}

const MAX_PAGE = 50;

/** The rental periods the For Rent filter offers (upstream RentalPeriodFilter). */
const RENTAL_PERIODS = PERIOD_OPTIONS.map((p) => ({ days: daysByPeriod[p], label: PERIOD_LABEL[p] }));

function landsListingFilters(f: LandFilters, owner: string | null, page = 1): LandFilters {
  return { ...f, owner, page, minEstateSize: f.minEstateSize || (f.category === "parcel" ? "" : "1") };
}

function useWide(query = "(min-width: 901px)"): boolean {
  const [wide, setWide] = useState(false);
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const m = window.matchMedia(query);
    const on = () => setWide(m.matches);
    on();
    m.addEventListener?.("change", on);
    return () => m.removeEventListener?.("change", on);
  }, [query]);
  return wide;
}

function Sentinel({ onVisible, active }: { onVisible(): void; active: boolean }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const cb = useRef(onVisible);
  cb.current = onVisible;
  useEffect(() => {
    const el = ref.current;
    if (!active || !el || typeof IntersectionObserver === "undefined") return;
    const io = new IntersectionObserver(([entry]) => entry?.isIntersecting && cb.current(), { root: null, rootMargin: "0px", threshold: 0.1 });
    io.observe(el);
    return () => io.disconnect();
  }, [active]);
  return <div ref={ref} className="shop-lb-sentinel" aria-hidden="true" />;
}

export default function LandsPage({ client, loadTiles }: LandsPageProps) {
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();
  const { account } = useShopWallet();
  const filters = useMemo(() => landsFiltersFromParams(params), [params]);
  const isMap = params.get("isMap") === "true";
  const mapSale = params.get("onlyOnSale") === "true" || (params.get("onlyOnSale") === null && params.get("onlyOnRent") !== "true");
  const mapRent = params.get("onlyOnRent") === "true";
  const showOwned = !!account && (isMap ? params.get("owned") !== "false" : params.get("owned") === "true");
  const [searchDraft, setSearchDraft] = useState(filters.search);
  const [filtersOpen, setFiltersOpen] = useState(false);
  const wide = useWide();

  useEffect(() => {
    setSearchDraft(filters.search);
  }, [filters.search]);

  const clearFilters = () => {
    setSearchDraft("");
    setParams(new URLSearchParams(), { replace: false });
  };

  // The URL every update builds on: the latest one, including an update this render has not seen yet. A slider
  // commits a moment after its release, from an older render's closure, and must not undo what came since.
  const latestParams = useRef(params);
  latestParams.current = params;
  // The history entry the last slider release created (by its router key), which the next release may replace.
  // `pending` waits for the navigation to land, when the entry's key is known.
  const location = useLocation();
  const sliderEntry = useRef<{ key: string | null; pending: boolean; slider: string | null }>({ key: null, pending: false, slider: null });
  // Any other move (Back, Forward, a link) ends the run, even onto the run's own entry.
  useEffect(() => {
    const { pending, slider } = sliderEntry.current;
    sliderEntry.current = pending ? { key: location.key, pending: false, slider } : { key: null, pending: false, slider: null };
  }, [location.key]);

  const update = (patch: Partial<LandFilters>, extra: Record<string, string | null> = {}, how: { slider?: string } = {}) => {
    const current = latestParams.current;
    const next: LandFilters = { ...landsFiltersFromParams(current), ...patch, page: 1 };
    if (patch.status && !landSortsFor(next.status).includes(next.sort)) next.sort = landSortsFor(next.status)[0]!;
    // Not for Sale has no price filter: its bounds go, so picking another status does not reapply them unseen.
    if (next.status === "unlisted") {
      next.minPrice = "";
      next.maxPrice = "";
    }
    const q = landsSearch(next);
    if (current.get("isMap") === "true") q.set("isMap", "true");
    if (current.has("owned")) q.set("owned", current.get("owned")!);
    for (const [k, v] of Object.entries(extra)) {
      if (v === null) q.delete(k);
      else q.set(k, v);
    }
    // A run of slider releases keeps one history entry: a release replaces the entry the previous one created while
    // that entry is still the current one. Back (another entry, even with the same query) or any other change
    // starts a new run.
    // Each slider keeps its own run: the price slider's releases never replace the plaza slider's entry.
    const run = sliderEntry.current;
    const replace = !!how.slider && run.key !== null && run.key === location.key && run.slider === how.slider;
    sliderEntry.current = { key: null, pending: !!how.slider, slider: how.slider ?? null };
    latestParams.current = q;
    setParams(q, { replace });
  };

  const setView = (map: boolean) => {
    if (map === isMap) return;
    const q = new URLSearchParams();
    if (map) {
      q.set("isMap", "true");
      if (filters.status === "rent") q.set("onlyOnRent", "true");
      else q.set("onlyOnSale", "true");
    } else if (filters.status !== "all") {
      q.set(filters.status === "rent" ? "onlyOnRent" : "onlyOnSale", "true");
    }
    setParams(q, { replace: false });
  };

  const setMapLayer = (key: "onlyOnSale" | "onlyOnRent" | "owned", on: boolean) => {
    const q = new URLSearchParams(params);
    const sale = key === "onlyOnSale" ? on : mapSale;
    const rent = key === "onlyOnRent" ? on : mapRent;
    if (key === "owned") {
      if (on) q.delete("owned");
      else q.set("owned", "false");
    }
    q.set("onlyOnSale", String(sale));
    if (rent) q.set("onlyOnRent", "true");
    else q.delete("onlyOnRent");
    setParams(q, { replace: false });
  };

  const tiles = useResource<TilesResult>(isMap ? (signal) => (loadTiles ? loadTiles(signal) : fetchTiles({ signal })) : null, [isMap]);
  const owned = useResource(account && isMap ? (signal) => fetchOwnedLand(account, { client: client ?? shopClient(), signal }) : null, [account, client, isMap]);
  const listKey = landsListKey(filters, showOwned ? account : null);
  const listing = useResource(
    !isMap ? (signal) => fetchLandNfts(landsListingFilters(filters, showOwned ? account : null), { client: client ?? shopClient(), signal }) : null,
    [isMap, listKey, client],
    isMap ? undefined : peekShopQuery<Awaited<ReturnType<typeof fetchLandNfts>>>(landsListingKey(listKey)),
  );
  const [more, setMore] = useState<{ key: string; pages: NftResult[][]; loading: boolean; failed: boolean }>({ key: "", pages: [], loading: false, failed: false });
  const moreNow = more.key === listKey ? more : { key: listKey, pages: [] as NftResult[][], loading: false, failed: false };
  const loadMoreRef = useRef<AbortController | null>(null);
  useEffect(() => () => loadMoreRef.current?.abort(), [listKey]);
  const loadMore = useCallback(() => {
    if (moreNow.loading) return;
    const page = moreNow.pages.length + 2;
    const ctrl = new AbortController();
    loadMoreRef.current = ctrl;
    setMore({ ...moreNow, loading: true, failed: false });
    fetchLandNfts(landsListingFilters(filters, showOwned ? account : null, page), { client: client ?? shopClient(), signal: ctrl.signal }).then(
      (r) => {
        if (!ctrl.signal.aborted) setMore((m) => (m.key === listKey ? { key: listKey, pages: [...m.pages, r.results], loading: false, failed: false } : m));
      },
      () => {
        if (!ctrl.signal.aborted) setMore((m) => (m.key === listKey ? { ...m, loading: false, failed: true } : m));
      },
    );
  }, [moreNow, filters, showOwned, account, client, listKey]);

  const ownedSets = useMemo(() => {
    const mine = new Set<string>();
    const rented = new Set<string>();
    for (const r of owned.data ?? []) {
      for (const p of landParcels(r)) {
        mine.add(`${p.x},${p.y}`);
        if (r.rental?.status === "executed") rented.add(`${p.x},${p.y}`);
      }
    }
    return { mine, rented };
  }, [owned.data]);

  const center = useMemo(() => {
    const t = tiles.data?.tiles;
    if (!t) return undefined;
    const wanted = Object.values(t).filter((tile) =>
      showOwned && ownedSets.mine.size ? ownedSets.mine.has(tile.id) : mapSale ? tile.price !== null : mapRent ? tile.rentalPricePerDay !== null : false,
    );
    return nearestTile({ x: 0, y: 0 }, wanted) ?? { x: 0, y: 0 };
  }, [tiles.data, mapSale, mapRent, showOwned, ownedSets]);

  const outage = listing.status === "error" ? indexOutage(listing.error) : null;
  const total = listing.data?.total ?? 0;
  const results = useMemo(() => [...(listing.data?.results ?? []), ...moreNow.pages.flat()], [listing.data, moreNow.pages]);
  const lastPage = moreNow.pages.at(-1);
  const hasMore =
    !!listing.data &&
    listing.data.results.length === LAND_PAGE_SIZE &&
    results.length < total &&
    (lastPage === undefined || lastPage.length === LAND_PAGE_SIZE) &&
    moreNow.pages.length + 1 < MAX_PAGE &&
    !moreNow.failed;

  if (isMap) {
    return (
      <div className="shop-lb shop-lb--map">
        <h1 className="shop-lb__sr">LAND</h1>
        <LandManaModal />
        <LandManaNotice className="shop-lb-mananote" />
        <section className="shop-lb-map" aria-label="LAND map">
          {tiles.status === "error" ? (
            <div className="shop-land-note shop-land-note--error" role="alert">
              <p>{tiles.error instanceof MapNotReadyError ? tiles.error.message : "The LAND map could not be loaded."}</p>
              <Button size="sm" variant="secondary" onClick={tiles.reload}>
                Try again
              </Button>
              <Button size="sm" variant="outline" onClick={() => setView(false)}>
                Show the list instead
              </Button>
            </div>
          ) : (
            <LandMap
              className="shop-lb-map__atlas"
              satellite
              tiles={tiles.data?.tiles ?? null}
              layers={{ onSale: mapSale, forRent: mapRent, owned: showOwned ? ownedSets.mine : null, rented: ownedSets.rented }}
              center={center}
              onOpen={(href) => navigate(href)}
              withLegend
              label="LAND map: drag to move, use the zoom buttons, select a parcel to open it"
              status={<MapGridAge />}
            />
          )}
          <div className="shop-lb-maptop">
            <div className="shop-lb-maptop__filters">
              <label className="shop-lb-square">
                <input type="checkbox" checked={mapSale} onChange={(e) => setMapLayer("onlyOnSale", e.target.checked)} /> Available to buy
              </label>
              <label className="shop-lb-square">
                <input type="checkbox" checked={mapRent} onChange={(e) => setMapLayer("onlyOnRent", e.target.checked)} /> Available to rent
              </label>
              {account ? (
                <label className="shop-lb-square">
                  <input type="checkbox" checked={showOwned} onChange={(e) => setMapLayer("owned", e.target.checked)} /> Owned by me
                </label>
              ) : null}
            </div>
            <ViewToggle isMap onChange={setView} />
            {/* On phones this bar spans the map's top edge over its status corner: the age shows here instead, while the map does. */}
            {tiles.status === "error" ? null : (
              <div className="shop-lb-maptop__age">
                <MapGridAge />
              </div>
            )}
          </div>
          {tiles.status === "loading" ? (
            <p className="shop-lb-map__loading" role="status" aria-live="polite">
              Loading the map…
            </p>
          ) : null}
        </section>
        <LandWalletNotice />
      </div>
    );
  }

  return (
    <div className="shop-lb">
      <h1 className="shop-lb__sr">LAND</h1>
      <LandManaModal />
      <div className="shop-lb__row">
        <div className={`shop-lb__sidebar${filtersOpen ? " is-open" : ""}`}>
          <div className="shop-lb__sheethead">
            <span>Filters</span>
            <button type="button" onClick={() => setFiltersOpen(false)}>
              Done
            </button>
          </div>
          <ShopLandFilters filters={filters} onChange={(patch, how) => update(patch, {}, how)} rentalPeriods={RENTAL_PERIODS} />
          {wide ? <LandWalletNotice /> : null}
        </div>
        <section className="shop-lb__main" aria-label="LAND results" aria-busy={listing.status === "loading"}>
          <LandManaNotice className="shop-lb-mananote" />
          <ShopFilterBar
            total={listing.data ? total : listing.status === "error" ? null : 0}
            loading={!listing.data && listing.status === "loading"}
            query={filters.search || undefined}
            chips={landChips(filters, update)}
            onClearChips={() => update(LAND_CHIP_RESET)}
            sort={filters.sort}
            sortOptions={landSortsFor(filters.status).map((key) => ({ key, label: LAND_SORT_LABEL[key] }))}
            onSort={(sort) => update({ sort: sort as LandFilters["sort"] })}
            onOpenFilters={() => setFiltersOpen(true)}
            search={
              <div className="shop-lb-tools">
                <form
                  role="search"
                  className="shop-lb-search"
                  onSubmit={(e) => {
                    e.preventDefault();
                    update({ search: searchDraft.trim() });
                  }}
                >
                  <SearchBar
                    role="searchbox"
                    label="Search LAND"
                    placeholder="Search"
                    value={searchDraft}
                    onValueChange={setSearchDraft}
                    onClear={() => {
                      setSearchDraft("");
                      if (filters.search) update({ search: "" });
                    }}
                    leading={<GeneralSearch size={20} />}
                  />
                </form>
                <ViewToggle isMap={false} onChange={setView} />
              </div>
            }
          />
          {wide ? null : <LandWalletNotice />}
          {listing.status === "loading" && !listing.data ? (
            <ul className="shop-lb-grid" aria-hidden="true">
              {Array.from({ length: 12 }, (_, i) => (
                <li key={i}>
                  <ShopCardSkeleton variant="catalogue" data-testid="land-skeleton" />
                </li>
              ))}
            </ul>
          ) : outage ? (
            <div className="shop-land-note shop-land-note--warn" role="status">
              <p>LAND listings cannot be shown right now: {outage.message} This is a delay in our index, not an empty market.</p>
              <Button size="sm" variant="secondary" onClick={listing.reload}>
                Try again
              </Button>
            </div>
          ) : listing.status === "error" ? (
            <div className="shop-land-note shop-land-note--error" role="alert">
              <p>The LAND listings could not be loaded.</p>
              <Button size="sm" variant="secondary" onClick={listing.reload}>
                Try again
              </Button>
            </div>
          ) : listing.data && listing.data.results.length === 0 ? (
            <EmptyState
              appearance="shop"
              titleAs="h2"
              title="No LAND matches these filters"
              subtitle={filters.status === "rent" ? "Nothing is listed for rent with these filters." : "Try other filters or look at all land."}
              actions={<Button size="md" onClick={clearFilters}>Clear filters</Button>}
            />
          ) : listing.data ? (
            <>
              <ul className="shop-lb-grid" role="feed" aria-busy={moreNow.loading}>
                {results.map((r, i) => (
                  <li key={`${r.nft.id}-${i}`}>
                    <LandCard result={r} position={i} />
                  </li>
                ))}
                {hasMore || moreNow.loading
                  ? Array.from({ length: 4 }, (_, i) => (
                      <li key={`skeleton-${i}`} aria-hidden="true">
                        <ShopCardSkeleton variant="catalogue" data-testid="land-skeleton" />
                      </li>
                    ))
                  : null}
              </ul>
              {hasMore ? <Sentinel active={!moreNow.loading} onVisible={loadMore} /> : null}
              {moreNow.failed ? (
                <div className="shop-land-note shop-land-note--error shop-lb-more" role="alert">
                  <p>More LAND could not be loaded.</p>
                  <Button size="sm" variant="secondary" onClick={() => setMore({ ...moreNow, failed: false })}>
                    Try again
                  </Button>
                </div>
              ) : null}
            </>
          ) : null}
        </section>
      </div>
    </div>
  );
}
