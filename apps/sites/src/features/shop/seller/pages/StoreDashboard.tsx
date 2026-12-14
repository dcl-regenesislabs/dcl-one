// from: shop@053885fd:app/src/pages/MyStore.tsx (the page: its tabs in the URL, the period and currency every figure
//       is read in, the reads, the issue and discount flows the sections open, and the invented store)
// The creator's store dashboard. The sections are the Shop's UI (`@dcl/one-ui/apps/shop/store`); this page owns the
// reads, the state they are read with, and the flows.

import { useQueryClient } from "@tanstack/react-query";
import { forwardRef, useCallback, useEffect, useMemo, useState } from "react";
import { Link, useLinkClickHandler, useSearchParams } from "react-router";

import { Dropdown, Modal } from "@dcl/one-ui";
import { useReviewAttempts } from "@dcl/one-ui/apps/shop/checkout/useReviewAttempts";
import { useShopCapabilities } from "@dcl/one-ui/apps/shop/capabilities";
import { useProfile, useProfiles } from "@dcl/one-ui/apps/shop/useShopProfiles";
import {
  STORE_TABS,
  StoreAudienceTiles,
  StoreBestSellers,
  StoreBuyers,
  StoreCollectionsPanel,
  StoreCurrencyContext,
  StoreCurrencySwitch,
  StoreDiscountsPanel,
  StoreDuo,
  StoreEndConfirm,
  StoreMasthead,
  StoreNote,
  StoreOwners,
  StorePerfHead,
  StorePeriodTrigger,
  StorePricingBanner,
  StoreRecentSales,
  StoreRewardOwners,
  StoreRoyalties,
  StoreSalesPanel,
  StoreSkeleton,
  StoreTabsBar,
  StoreTiles,
  rangeLabel,
  storeStyles,
  type StoreCollectionDiscount,
  type StoreDiscountRow,
  type StoreLinkProps,
  type StoreLinkType,
  type StoreProfiles,
  type StoreRewardItem,
  type StoreTab,
} from "@dcl/one-ui/apps/shop/store";
import { t } from "@shop/discovery/intl";
import { shopPath } from "@shop/route-pages";
import { usdBy, usdOfWei, type StoreCurrency } from "@shop/market/manaUsd";
import { TopOwnersUnavailableError, type TopOwnersSort } from "@shop/market/storeAudience";
import { deltaOf, type Buyer } from "@shop/market/storeMetrics";
import { RANGE_KEYS, resolveRange, type CompareMode, type StoreRange } from "@shop/market/storeRange";
import type { StoreCollection, StoreItem } from "@shop/market/storeStats";
import type { ColumnSort } from "@shop/market/tableSort";
import type { SaleableCollection } from "@shop/market/saleableCollections";
import { LoadFailure, useShopProvider } from "../../market/components/kit";
import { CreatorSaleForm } from "../components/CreatorSales";
import ImportListings from "../components/ImportListings";
import { IssueForm } from "../components/IssueModal";
import { PrimaryListForm } from "../components/PrimaryListModal";
import StoreRangePicker from "../components/StoreRangePicker";
import { useCreatorSales, useManaUsdRates, useStore, useStoreComparison, useStoreRoyalties, useStoreSalesPage, useStoreStats, useTopOwners } from "../hooks";
import { endSale, isSaleCapped, liveSaleStatus, type CreatorSale } from "../lib/coupons";
import "./sellerpages.css";

const SALES_PER_PAGE = 5;
const OWNERS_PER_PAGE = 5;
const ROYALTIES_PER_PAGE = 5;
const CURRENCY_KEY = "shop.my-store.currency";
const LINK_TYPES: StoreLinkType[] = ["website", "twitter", "discord", "facebook"];
/** The invented store's rate for figures that are not tied to a day. */
const MOCK_TODAY_RATE = 0.093;

/** The currency the creator last chose, per browser; MANA until they choose, since that is what they are paid in. */
function storedCurrency(): StoreCurrency {
  try {
    return localStorage.getItem(CURRENCY_KEY) === "usd" ? "usd" : "mana";
  } catch {
    return "mana";
  }
}

function rememberCurrency(currency: StoreCurrency): void {
  try {
    localStorage.setItem(CURRENCY_KEY, currency);
  } catch {
    // A browser that will not store it is not a reason to refuse the switch.
  }
}

type StoreMock = typeof import("../lib/storeMock");

/** The invented store, loaded only when asked for, so its two years of made-up sales never reach a real visit. */
function usePreviewMock(preview: boolean): StoreMock | null {
  const [loaded, setLoaded] = useState<StoreMock | null>(null);
  useEffect(() => {
    // Statically false in a production build, so the bundler drops the import and never emits the mock's chunk.
    if (!import.meta.env.DEV || !preview) return;
    let live = true;
    void import("../lib/storeMock").then((module) => live && setLoaded(module));
    return () => {
      live = false;
    };
  }, [preview]);
  return preview ? loaded : null;
}

/** `?tab=audience` opens that tab; anything else opens the overview. */
function storedTab(raw: string | null): StoreTab {
  return (STORE_TABS as readonly string[]).includes(raw ?? "") ? (raw as StoreTab) : "overview";
}

/** The router's link, for the sections' in-app links. */
const RouterLink = forwardRef<HTMLAnchorElement, StoreLinkProps>(function RouterLink({ href, ...rest }, ref) {
  return <Link ref={ref} to={href} {...rest} />;
});

/** A plain anchor, for an in-page jump. */
function AnchorLink(props: StoreLinkProps) {
  return <a {...props} />;
}

/** Edit store carries where it came from, so the settings page's back arrow returns here. */
const itemHref = (contractAddress: string, itemId: string) => shopPath("itemDetail", { contractAddress, itemId });
const accountHref = (address: string) => shopPath("account", { address: address.toLowerCase() });
const collectionHrefs = {
  collection: (collection: StoreCollection) => shopPath("collection", { contractAddress: collection.contractAddress }),
  item: (collection: StoreCollection, item: StoreItem) => itemHref(collection.contractAddress, item.itemId),
  manage: (collection: StoreCollection) => `/create/collections${collection.collectionId ? `/${collection.collectionId}` : ""}`,
};

function toProfiles(found: Record<string, { name: string; picture: string | null }>): StoreProfiles {
  return new Map(Object.entries(found).map(([address, profile]) => [address, { name: profile.name, face: profile.picture }]));
}

function discountRow(sale: CreatorSale, collections: StoreCollection[]): StoreDiscountRow {
  const only = sale.collections.length === 1 ? sale.collections[0]!.toLowerCase() : null;
  const collection = only ? collections.find((c) => c.contractAddress === only) : undefined;
  return {
    id: sale.id,
    status: liveSaleStatus(sale),
    pct: sale.discount / 10_000,
    collections: sale.collections,
    name: collection?.name ?? null,
    mosaic: collection ? collection.items.map((item) => ({ id: item.key, thumbnail: item.thumbnail, rarity: item.rarity })) : null,
    effective: sale.checks.effective,
    expiration: sale.checks.expiration,
    used: sale.state?.uses ?? 0,
    total: isSaleCapped(sale) ? sale.checks.uses : null,
  };
}

/**
 * One discount's "end it now?", bound to what it signs: the review attempt belongs to this confirmation and is revoked
 * the moment it leaves the screen (kept, another row's confirmation, another page, a new status, another tab), so a
 * wallet that answers late cannot send a cancellation nobody is looking at.
 */
function EndConfirm({ sale, onKeep, onEnded }: { sale: CreatorSale; onKeep: () => void; onEnded: () => void }) {
  const queryClient = useQueryClient();
  const provider = useShopProvider();
  const attempts = useReviewAttempts();
  return (
    <StoreEndConfirm
      onKeep={onKeep}
      onEnded={onEnded}
      onConfirm={async () => {
        if (!provider) throw new Error("Sign in with your wallet to end the discount.");
        await endSale({ provider, review: attempts.begin(), sale });
        await queryClient.invalidateQueries({ queryKey: ["creator-sales"] });
      }}
    />
  );
}

/** The discounts panel, whose confirmations each own what they sign. Keyed by the account, so a new one starts clean. */
function DiscountsHost({
  rows,
  sales,
  loading,
  failed,
  hasSaleable,
  onCreate,
  canEnd,
}: {
  rows: StoreDiscountRow[];
  sales: CreatorSale[];
  loading: boolean;
  failed: boolean;
  hasSaleable: boolean;
  onCreate?: () => void;
  canEnd: boolean;
}) {
  const provider = useShopProvider();
  return (
    <StoreDiscountsPanel
      rows={rows}
      loading={loading}
      failed={failed}
      hasSaleable={hasSaleable}
      onCreate={onCreate}
      renderConfirm={
        canEnd && provider
          ? (row, actions) => {
              const sale = sales.find((s) => s.id === row.id);
              return sale ? <EndConfirm key={`${row.id}:${row.status}`} sale={sale} onKeep={actions.keep} onEnded={actions.ended} /> : null;
            }
          : undefined
      }
    />
  );
}

export default function StoreDashboard({ address, preview = false }: { address: string | null; preview?: boolean }) {
  const caps = useShopCapabilities();
  const [params, setParams] = useSearchParams();
  const [range, setRange] = useState<StoreRange>({ key: "30d" });
  const [rangeOpen, setRangeOpen] = useState(false);
  const [currency, setCurrency] = useState<StoreCurrency>(storedCurrency);
  const [compare, setCompare] = useState<CompareMode>("previous");
  const [salesPage, setSalesPage] = useState(0);
  const [ownerSort, setOwnerSort] = useState<ColumnSort<TopOwnersSort>>({ key: "nfts", dir: "desc" });
  const [ownerPage, setOwnerPage] = useState(0);
  const [royaltiesOpen, setRoyaltiesOpen] = useState(false);
  const [royaltyPage, setRoyaltyPage] = useState(0);
  const [buyersShown, setBuyersShown] = useState<string[]>([]);
  // Dismissing the pricing nudge lasts this visit only: the listings it is about are still priced in MANA tomorrow.
  const [pricingDismissed, setPricingDismissed] = useState(false);
  const [issuing, setIssuing] = useState<{ contractAddress: string; itemId: string; recipients?: string[] } | null>(null);
  const [listing, setListing] = useState<{ contractAddress: string; itemId: string } | null>(null);
  const [saleOpen, setSaleOpen] = useState(false);
  const [saleCollection, setSaleCollection] = useState<string | null>(null);
  const [rewardOpen, setRewardOpen] = useState(false);
  const [rewardCount, setRewardCount] = useState(10);
  const [rewardRanking, setRewardRanking] = useState<TopOwnersSort>("nfts");
  const [rewardItem, setRewardItem] = useState<StoreRewardItem | null>(null);

  // Recomputed with the range, not per render, so the query keys stay put for the whole visit.
  const resolved = useMemo(() => resolveRange(range, Date.now()), [range]);
  const period = range.key;
  const periodLabel = period === "custom" && resolved.from != null ? rangeLabel(resolved.from, resolved.to) : t(`myStore.period${period}`);

  // The tab lives in the URL, so a refresh, the back button and a shared link all land on it. `?tabs=off` lays every
  // section out on one page. A creator without discounts has no Discounts tab, and a link to it opens the overview.
  const tabs = STORE_TABS.filter((key) => key !== "discounts" || preview || caps.creatorSales);
  const tabbed = params.get("tabs") !== "off";
  const chosen = storedTab(params.get("tab"));
  const tab: StoreTab = tabs.includes(chosen) ? chosen : "overview";
  const setTab = useCallback(
    (next: StoreTab) =>
      setParams(
        (prev) => {
          const query = new URLSearchParams(prev);
          if (next === "overview") query.delete("tab");
          else query.set("tab", next);
          return query;
        },
        { replace: true },
      ),
    [setParams],
  );
  const shows = (section: StoreTab) => !tabbed || tab === section;

  // The invented store reads nothing: it has no address, and it replaces what the reads return, not the page.
  const reads = preview ? null : address;
  const profile = useProfile(reads);
  const store = useStore(reads);
  const live = useStoreStats(reads, resolved);
  const sales = useStoreSalesPage(reads, resolved, salesPage, SALES_PER_PAGE);
  const comparisonRead = useStoreComparison(reads, resolved, compare, shows("overview"));
  const rates = useManaUsdRates(resolved, currency === "usd" && !preview);
  const ownersRead = useTopOwners(reads, ownerSort, ownerPage, OWNERS_PER_PAGE, shows("audience"));
  const royaltiesRead = useStoreRoyalties(reads, resolved, royaltyPage, ROYALTIES_PER_PAGE, royaltiesOpen);
  const discountsRead = useCreatorSales(reads, caps.creatorSales);
  const mock = usePreviewMock(preview);

  const stats = preview ? (mock?.mockStats ?? null) : live.stats;
  const trend = mock ? { ...live.trend, collectors: mock.mockCollectors, buyers: mock.mockBuyers } : live.trend;
  const savesByKey = mock ? mock.mockSaves : live.saves;
  const saleable: SaleableCollection[] = mock ? mock.mockSaleable : live.saleable;
  const chartRows = mock ? mock.mockChartRows : live.sales.rows;
  const salesRows = mock ? mock.mockSaleRows : sales.rows;
  const rateBook = mock ? mock.mockRateBook : rates.book;
  const owners = mock ? mock.mockTopOwners(ownerSort, ownerPage, OWNERS_PER_PAGE) : ownersRead.data;
  const royalties = mock ? mock.mockRoyalties(royaltyPage, ROYALTIES_PER_PAGE) : royaltiesRead.data;
  const discounts = mock ? mock.mockSales : discountsRead.data;

  const itemUsd = useMemo(
    () =>
      preview
        ? new Map((stats?.collections ?? []).flatMap((c) => c.items.map((i) => [i.key.toLowerCase(), usdOfWei(i.earnedWei, MOCK_TODAY_RATE)] as const)))
        : // First sales only, like the MANA figure beside it: a resale moves a copy that already sold.
          usdBy(live.sales.rows, rateBook, (row) => (row.itemId === null || row.type !== "mint" ? null : `${row.contractAddress.toLowerCase()}-${row.itemId}`)).totals,
    [preview, stats, live.sales.rows, rateBook],
  );
  const buyerTotals = useMemo(() => usdBy(live.sales.rows, rateBook, (row) => row.buyer.toLowerCase()).totals, [live.sales.rows, rateBook]);
  const buyerUsd = (buyer: Buyer) => (preview ? usdOfWei(buyer.spentWei, MOCK_TODAY_RATE) : (buyerTotals.get(buyer.address.toLowerCase()) ?? null));
  // In dollars the delta compares dollars: a flat month in MANA can be a bad one in dollars, and the reverse.
  const earningsDelta =
    currency === "usd" ? (stats?.earningsUsd != null && live.previousEarnedUsd != null ? deltaOf(stats.earningsUsd, live.previousEarnedUsd) : null) : trend.earnings;

  // Only the faces on screen: one batched read for the sales, the buyers, the owners and the resales shown.
  const onScreen = useMemo(
    () => [...salesRows.map((r) => r.buyer), ...buyersShown, ...(owners?.data ?? []).map((o) => o.address), ...(royalties?.data ?? []).map((r) => r.buyer)],
    [salesRows, buyersShown, owners, royalties],
  );
  const found = useProfiles(preview ? [] : onScreen);
  const profiles = useMemo(() => toProfiles(found), [found]);

  const running = (discounts ?? []).filter((s) => s.status === "active" || s.status === "scheduled").length;
  const discountByCollection = useMemo(() => {
    const map = new Map<string, StoreCollectionDiscount>();
    for (const sale of discounts ?? []) {
      if (sale.status !== "active" && sale.status !== "scheduled") continue;
      for (const ca of sale.collections)
        map.set(ca.toLowerCase(), { pct: sale.discount / 10_000, until: sale.checks.expiration, used: sale.state?.uses ?? 0, total: isSaleCapped(sale) ? sale.checks.uses : null });
    }
    return map;
  }, [discounts]);
  // Every discount the creator has run, what is still on first and then newest first.
  const discountRows = useMemo(() => {
    const liveNow = (sale: CreatorSale) => {
      const status = liveSaleStatus(sale);
      return status === "active" || status === "scheduled";
    };
    return [...(discounts ?? [])].sort((a, b) => Number(liveNow(b)) - Number(liveNow(a)) || b.createdAt - a.createdAt).map((sale) => discountRow(sale, stats?.collections ?? []));
  }, [discounts, stats]);

  const itemsByKey = useMemo(
    () => new Map((stats?.collections ?? []).flatMap((c) => c.items.map((i) => [`${c.contractAddress.toLowerCase()}-${i.itemId}`, { item: i, collection: c.name }] as const))),
    [stats],
  );
  const writableKeys = useMemo(() => new Set((live.builderCatalogue ?? []).map((item) => `${item.contractAddress.toLowerCase()}-${item.blockchainItemId}`)), [live.builderCatalogue]);
  /** What a reward can be issued from: every item with copies left, most left first. */
  const rewardItems = useMemo(
    () =>
      (stats?.collections ?? [])
        .flatMap((c) => c.items.filter((i) => i.left > 0 && (preview || writableKeys.has(`${c.contractAddress.toLowerCase()}-${i.itemId}`))).map((i) => ({ contractAddress: c.contractAddress, itemId: i.itemId, name: i.name, thumbnail: i.thumbnail, collectionName: c.name, left: i.left })))
        .sort((a, b) => b.left - a.left),
    [stats, preview, writableKeys],
  );
  const rewardRecipientsRead = useTopOwners(reads, { key: rewardRanking, dir: "desc" }, 0, rewardCount, rewardOpen);
  const rewardRecipients = (mock ? mock.mockTopOwners({ key: rewardRanking, dir: "desc" }, 0, rewardCount) : rewardRecipientsRead.data)?.data.filter(
    (owner) => owner.address.toLowerCase() !== address?.toLowerCase(),
  );
  const rewardFound = useProfiles(rewardOpen && !preview ? (rewardRecipients ?? []).map((o) => o.address) : []);
  const rewardProfiles = useMemo(() => toProfiles(rewardFound), [rewardFound]);

  const signedIn = !!address && !preview;
  const canDiscount = (preview || (caps.creatorSales && signedIn)) && saleable.length > 0;
  const openSale = canDiscount ? () => setSaleOpen(true) : undefined;
  // Writes only ever resolve against the Builder's items, on the chain it serves; a row known only from the public
  // feeds (another network, or a collection the Builder left out) is shown but takes no write.
  const catalogueItem = (pick: { contractAddress: string; itemId: string } | null) =>
    pick ? live.builderCatalogue?.find((item) => item.contractAddress.toLowerCase() === pick.contractAddress.toLowerCase() && item.blockchainItemId === pick.itemId) : undefined;
  const writable = (collection: StoreCollection, item: StoreItem) => preview || writableKeys.has(`${collection.contractAddress.toLowerCase()}-${item.itemId}`);
  const issuingItem = catalogueItem(issuing);
  const listingItem = catalogueItem(listing);
  // Back from the settings to this same view: the tab, the layout (`?tabs=off`) and whatever else the address holds.
  const fromHere = params.toString() ? `${shopPath("myStore")}?${params}` : shopPath("myStore");
  const onEdit = useLinkClickHandler<HTMLAnchorElement>(shopPath("storeSettings"), { state: { from: fromHere } });
  const storeLinks = LINK_TYPES.flatMap((type) => {
    const href = store.data?.links?.[type];
    return href ? [{ type, href }] : [];
  });
  const items = (stats?.collections ?? []).reduce((n, c) => n + c.items.length, 0);
  const ownersUnavailable = ownersRead.error instanceof TopOwnersUnavailableError;
  const salePick = saleable.find((c) => c.contractAddress === saleCollection) ?? (saleable.length === 1 ? saleable[0] : undefined);
  // `?discount=<collection>` (the link a discount announcement carries) opens the flow on that collection once it has
  // loaded, behind the same switch as every other way in, then leaves the URL so a refresh does not reopen it.
  const discountParam = params.get("discount")?.toLowerCase() ?? null;
  const discountTarget = discountParam && canDiscount ? saleable.find((c) => c.contractAddress.toLowerCase() === discountParam) : undefined;
  useEffect(() => {
    if (!discountTarget) return;
    setSaleCollection(discountTarget.contractAddress);
    setSaleOpen(true);
    setParams(
      (prev) => {
        const query = new URLSearchParams(prev);
        query.delete("discount");
        return query;
      },
      { replace: true },
    );
  }, [discountTarget, setParams]);
  const rewardDefault = owners ? rewardItems.find((i) => i.left >= Math.min(rewardCount, owners.total)) : undefined;
  /** A new period is a new list for every read paged on the server: each starts again on its first page. */
  function startPagesOver() {
    setSalesPage(0);
    setRoyaltyPage(0);
  }

  const discountsPanel = (
    <DiscountsHost
      key={address ?? "signed-out"}
      rows={discountRows}
      sales={discounts ?? []}
      loading={!preview && discountsRead.isLoading}
      failed={!preview && discountsRead.isError}
      hasSaleable={saleable.length > 0}
      onCreate={openSale}
      canEnd={signedIn}
    />
  );

  return (
    <div className="seller-page">
      <StoreCurrencyContext.Provider value={currency}>
        <div className={storeStyles.root} data-testid="my-store">
          <StoreMasthead
            creatorName={profile?.name ? profile.name.charAt(0).toUpperCase() + profile.name.slice(1) : null}
            face={profile?.picture ?? null}
            summary={stats ? { collections: stats.collections.length, items } : null}
            links={storeLinks}
            publicHref={address && !preview ? shopPath("creator", { address }) : null}
            editHref={shopPath("storeSettings")}
            onEdit={onEdit}
          />

          <StorePerfHead
            title={tabbed ? undefined : t("myStore.performance")}
            tabsBar={tabbed ? <StoreTabsBar tabs={tabs} tab={tab} running={running} onTab={setTab} /> : undefined}
            controlsHidden={tabbed && tab === "discounts"}
            controls={
              <>
                <StoreCurrencySwitch
                  currency={currency}
                  onChange={(next) => {
                    setCurrency(next);
                    rememberCurrency(next);
                  }}
                />
                <StorePeriodTrigger label={periodLabel} open={rangeOpen} onToggle={() => setRangeOpen(!rangeOpen)}>
                  {rangeOpen ? (
                    <StoreRangePicker
                      from={resolved.from ?? resolved.to - 29 * 86_400_000}
                      to={resolved.to}
                      max={Date.now()}
                      presets={RANGE_KEYS.filter((key) => key !== "custom").map((key) => ({
                        key,
                        label: t(`myStore.period${key}`),
                        active: period === key,
                        onPick: () => {
                          setRange({ key });
                          setRangeOpen(false);
                          startPagesOver();
                        },
                      }))}
                      onClose={() => setRangeOpen(false)}
                      onApply={(from, to) => {
                        setRange({ key: "custom", from, to });
                        setRangeOpen(false);
                        startPagesOver();
                      }}
                    />
                  ) : null}
                </StorePeriodTrigger>
              </>
            }
          />
          {currency === "usd" && !preview && rates.isError ? (
            <p className={storeStyles.currencyNote} data-testid="store-usd-unavailable">
              {t("myStore.usdUnavailable")}
            </p>
          ) : currency === "usd" && stats && stats.unpricedSales > 0 ? (
            <p className={storeStyles.currencyNote} data-testid="store-usd-unpriced">
              {t("myStore.usdUnpriced", { count: stats.unpricedSales })}
            </p>
          ) : null}

          <div className={storeStyles.root} role={tabbed ? "tabpanel" : undefined} id="store-tab-panel" aria-labelledby={tabbed ? `store-tab-${tab}` : undefined}>
            {tabbed && tab === "discounts" ? discountsPanel : null}
            {tabbed && tab === "discounts" ? null : !preview && live.needsSigner ? (
              <StoreNote>{t("myStore.signInExpired")}</StoreNote>
            ) : !preview && live.error ? (
              <LoadFailure error={live.error} what="Your store" onRetry={live.refetch} />
            ) : !stats || (!preview && live.isLoading) ? (
              <StoreSkeleton />
            ) : (
              <>
                {shows("overview") ? (
                  <>
                    <StoreTiles
                      stats={stats}
                      trend={trend}
                      earningsDelta={earningsDelta}
                      period={period}
                      running={running}
                      onOpenDiscounts={tabbed && tabs.includes("discounts") ? () => setTab("discounts") : undefined}
                    />
                    <StoreSalesPanel
                      range={resolved}
                      rows={chartRows}
                      truncated={live.sales.truncated}
                      fetching={live.sales.isFetching || (currency === "usd" && !preview && rates.isFetching)}
                      collections={stats.collections}
                      compare={compare}
                      onCompare={setCompare}
                      comparison={mock ? { rows: mock.mockChartRows, truncated: false, isFetching: false } : comparisonRead}
                      currency={currency}
                      rateBook={rateBook}
                    />
                    <StoreDuo>
                      <StoreBestSellers stats={stats} period={period} currency={currency} itemUsd={itemUsd} itemHref={itemHref} />
                      <StoreRecentSales
                        rows={salesRows}
                        page={salesPage}
                        pages={preview ? 1 : sales.pages}
                        onPage={setSalesPage}
                        status={preview ? "ready" : sales.isError ? "failed" : sales.isPending ? "loading" : "ready"}
                        onRetry={sales.refetch}
                        collections={stats.collections}
                        profiles={profiles}
                        profilesLoading={false}
                        rateBook={rateBook}
                        itemHref={itemHref}
                        accountHref={accountHref}
                        viewAll={{ href: shopPath("activity"), linkComponent: RouterLink }}
                      />
                    </StoreDuo>
                  </>
                ) : null}

                {shows("collections") ? (
                  <>
                    {stats.classic > 0 && !pricingDismissed ? (
                      <StorePricingBanner count={stats.classic} href="#store-import" onDismiss={() => setPricingDismissed(true)} linkComponent={AnchorLink} />
                    ) : null}
                    <StoreCollectionsPanel
                      stats={stats}
                      currency={currency}
                      windowDays={resolved.days}
                      discountFor={(collection) => discountByCollection.get(collection.contractAddress) ?? null}
                      savesByKey={savesByKey}
                      hrefs={collectionHrefs}
                      onCreateDiscount={openSale}
                      onIssue={signedIn ? (collection, item) => setIssuing({ contractAddress: collection.contractAddress, itemId: item.itemId }) : undefined}
                      onList={signedIn ? (collection, item) => setListing({ contractAddress: collection.contractAddress, itemId: item.itemId }) : undefined}
                      writable={writable}
                      linkComponent={RouterLink}
                    />
                    {stats.unattributed > 0 ? <StoreNote>{t("myStore.unattributed", { count: stats.unattributed })}</StoreNote> : null}
                    {signedIn ? (
                      <section className={storeStyles.panel} id="store-import" aria-labelledby="store-import-h">
                        <h2 className={storeStyles.panelTitle} id="store-import-h">
                          {t("myStore.importTitle")}
                        </h2>
                        <ImportListings />
                      </section>
                    ) : null}
                  </>
                ) : null}

                {!tabbed && (preview || caps.creatorSales) ? discountsPanel : null}

                {shows("audience") ? (
                  <>
                    {tabbed ? null : (
                      <div className={storeStyles.sectionHead}>
                        <h2 className={storeStyles.sectionTitle}>{t("myStore.audience")}</h2>
                        <p className={storeStyles.sectionSub}>{t("myStore.audienceSub")}</p>
                      </div>
                    )}
                    <StoreAudienceTiles
                      stats={stats}
                      collectors={trend.collectors}
                      royaltiesDelta={trend.royalties ?? null}
                      period={period}
                      royaltiesOpen={royaltiesOpen}
                      onToggleRoyalties={() => {
                        setRoyaltiesOpen(!royaltiesOpen);
                        setRoyaltyPage(0);
                      }}
                    />
                    {royaltiesOpen ? (
                      <StoreRoyalties
                        read={royalties}
                        failed={!preview && royaltiesRead.isError}
                        page={royaltyPage}
                        pages={Math.max(1, Math.ceil((royalties?.total ?? 0) / ROYALTIES_PER_PAGE))}
                        onPage={setRoyaltyPage}
                        itemsByKey={itemsByKey}
                        profiles={profiles}
                        rateBook={rateBook}
                        itemHref={itemHref}
                        accountHref={accountHref}
                      />
                    ) : null}
                    <StoreBuyers buyers={trend.buyers} profiles={profiles} onShown={setBuyersShown} buyerUsd={buyerUsd} accountHref={accountHref} />
                    {/* Hidden when the read fails for any reason other than size: a panel that only says "unavailable" is noise. */}
                    {owners || ownersUnavailable ? (
                      <StoreOwners
                        owners={owners}
                        sort={ownerSort}
                        onSort={(next) => {
                          setOwnerSort(next);
                          setOwnerPage(0);
                        }}
                        page={ownerPage}
                        onPage={setOwnerPage}
                        profiles={profiles}
                        accountHref={accountHref}
                        onReward={signedIn || preview ? () => setRewardOpen(true) : undefined}
                      />
                    ) : null}
                  </>
                ) : null}
              </>
            )}
          </div>

          {issuing && issuingItem ? (
            <Modal title={t("myStore.issueCopies")} titleHidden onClose={() => setIssuing(null)}>
              <IssueForm item={issuingItem} initialRecipients={issuing.recipients} onClose={() => setIssuing(null)} />
            </Modal>
          ) : null}

          {listing && listingItem ? (
            <Modal title={t("myStore.putOnSale")} titleHidden onClose={() => setListing(null)}>
              <PrimaryListForm item={listingItem} onClose={() => setListing(null)} />
            </Modal>
          ) : null}

          {saleOpen ? (
            <Modal title={t("myStore.newDiscount")} onClose={() => setSaleOpen(false)}>
              {saleable.length > 1 ? (
                <Dropdown<string>
                  label={t("myStore.colCollection")}
                  options={saleable.map((c) => ({ value: c.contractAddress, label: c.name }))}
                  value={salePick?.contractAddress ?? null}
                  placeholder={t("myStore.chart.allCollections")}
                  onChange={setSaleCollection}
                />
              ) : null}
              {salePick && !preview ? (
                <CreatorSaleForm
                  key={salePick.contractAddress}
                  collection={salePick}
                  onClose={() => {
                    setSaleOpen(false);
                    setSaleCollection(null);
                  }}
                />
              ) : null}
            </Modal>
          ) : null}

          {rewardOpen && owners ? (
            <StoreRewardOwners
              ownerCount={owners.total}
              items={rewardItems}
              count={Math.min(rewardCount, owners.total)}
              onCount={setRewardCount}
              ranking={rewardRanking}
              onRanking={setRewardRanking}
              item={rewardItem ?? rewardDefault ?? null}
              onItem={setRewardItem}
              recipients={rewardRecipients ?? []}
              loading={!preview && rewardRecipientsRead.isFetching}
              profiles={rewardProfiles}
              onClose={() => setRewardOpen(false)}
              onContinue={() => {
                const item = rewardItem ?? rewardDefault;
                setRewardOpen(false);
                // The invented store has no account to issue from; the choice is as far as it goes.
                if (!item || preview) return;
                setIssuing({ contractAddress: item.contractAddress, itemId: item.itemId, recipients: (rewardRecipients ?? []).map((o) => o.address) });
              }}
            />
          ) : null}
        </div>
      </StoreCurrencyContext.Provider>
    </div>
  );
}
