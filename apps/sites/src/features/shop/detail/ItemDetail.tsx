// from: shop@2d3bf62:app/src/pages/ItemDetail.tsx, app/src/pages/ItemDetail.styles.ts;
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/contracts/:contractAddress/items/:itemId`,
//       `/contracts/:contractAddress/tokens/:tokenId`), webapp/src/modules/{item,nft}/actions.ts (FETCH_ITEM_REQUEST, FETCH_NFT_REQUEST),
//       webapp/src/modules/asset/actions.ts (FETCH_SMART_WEARABLE_REQUIRED_PERMISSIONS_REQUEST, FETCH_SMART_WEARABLE_VIDEO_HASH_REQUEST);
//       v2 ui3/src/marketplace/pages/MkAssetDetailView.tsx, MkAssetPage.tsx (superseded)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { Suspense, useEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router";

import { Button, EmptyState, ShopBadgeSkeleton, ShopOfferStock, ShopSaleTimer, Tooltip, ShopIndexNotice as IndexNotice, useShopQuery, ShopGlyph as Icon } from "@dcl/one-ui";
import { useCart, useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { itemAsset, tokenAsset, type AssetId } from "@shop/model/asset";
import { parseEvmAddress, shortAddress, sameAddress } from "@shop/model/address";
import { parseManaWei, parseUsdCents, type ManaWei, type UsdCents } from "@shop/model/money";
import { offerQuote, offerSettlementKey, type CartListingRef, type PurchaseOffer } from "@shop/model/purchase";
import type { CartAddInput } from "@shop/cart/store";
import type { MixedPayment } from "@shop/payment/present";
import type { PaymentMethod } from "@shop/model/settlement";
import { SHOP_BASE } from "@shop/route-aliases";
import { shopPath } from "@shop/route-pages";
import FavoriteButton from "../market/components/FavoriteButton";
import { fetchCatalogItems, fetchCollection, fetchCollectionItems, fetchRelatedItems, type UnifiedListing } from "@shop/discovery/api";
import { cardEligibility } from "@shop/discovery/cardPrice";
import { cartInputFor } from "@/features/shop/discovery/components/AssetCard";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import { DetailCollection, DetailCreator } from "@/features/shop/detail/components/DetailBadges";

import Rail from "../discovery/components/Rail";
import { ShopSaleTag as SaleTag } from "@dcl/one-ui";
import SuggestedForYouRow, { RAIL_SIZE as SUGGESTED_RAIL_SIZE, useSuggestedForYou } from "../discovery/components/SuggestedForYouRow";
import { suggestedHiddenReason } from "@shop/discovery/lib/suggestionEvents";
import { indexUnavailable } from "@shop/discovery/freshness";
import { useSaleActive } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { useSeo } from "../discovery/catalogue-document";
import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { categoryHref, rarityHref, smartHref } from "@shop/discovery/lib/chip-links";
import { categoryIcon, genderIcon } from "@/features/shop/discovery/lib/itemIcons";
import { isListingForSale } from "@shop/discovery/lib/pricing";
import { MAX_SUPPLY, rarityCardPalette, rarityDescription, rarityGlowCoreRgb, rarityGlowRgb, rarityLabel } from "@shop/discovery/lib/rarity";
import { recordViewed } from "../discovery/lib/recently-viewed";
import { itemRoute, routeSegment, tokenRoute } from "@shop/discovery/lib/routes";
import { saleDiscountPct, saleUnitsHint } from "@shop/discovery/lib/sale";
import { mergeSuggestions, SUGGESTIONS_TARGET } from "@shop/discovery/lib/suggestions";

import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { useReadOnClose } from "./lib/useReadOnClose";
import {
  fetchClassicItemOrders,
  fetchItemMeta,
  fetchItemResales,
  fetchOwnedItemCount,
  fetchOwnedToken,
  fetchTokenById,
  fetchPrimaryListingForItem,
  fetchUnifiedListingForItem,
  itemListingKey,
} from "@shop/detail/api";
import type { LegacyOrderRef } from "@shop/detail/api";
import { fetchItemVideoUrl, fetchSmartWearableRequiredPermissions } from "./builder";
import ItemPreview from "@/features/shop/detail/components/ItemPreview";
import NotifyMe from "./components/NotifyMe";
import { pdpText } from "@shop/detail/lib/copy";
import PaymentPanel from "@/features/shop/detail/components/PaymentPanel";
import ResaleOffers from "./components/ResaleOffers";
import { ItemOwners, LatestSales } from "./components/TradeHistory";
import { itemIdFromTokenId } from "@shop/detail/lib/token-id";
import { railIdentity } from "./lib/railIdentity";
import { DialogBoundary, preloadable } from "./lib/preloadable";
import { itemUrn } from "@shop/detail/lib/urn";
import { fetchVrmExportBlocked } from "@/features/shop/detail/lib/wearable-rules";
import { offerQueryKey, offersRevalidation, useOffers, type OfferQuery } from "./offers";
import { EnsureQueryClient, useShopServices } from "../checkout/services";
import { useManaBalance } from "@/features/shop/credits/hooks";
import { useBuysInPlace, usePurchaseLauncher } from "./purchase";
import { takeBuyNowReturn, type BuyNowReturn } from "../credits/returns";
import { listingTypeFor } from "@shop/market/access-rule";
import { landCategoryOf } from "@shop/land/contracts";
import { serviceBase } from "@web-core/catalyst/client";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { shopReads } from "@/data/lib/shop/reads";
import "./itemdetail.css";

// The purchase dialogs and the LAND page carry the checkout and LAND code: a visitor needs them only after a buy click
// or on a LAND token, so they load on demand and the item page hydrates without them.
const BuyModal = preloadable(() => import("./components/BuyModal"));
const CombinedBuy = preloadable(() => import("@/features/shop/detail/components/CombinedBuy"));
const LegacyOrderBuy = preloadable(() => import("@/features/shop/detail/components/LegacyOrderBuy"));
const LandBranch = preloadable(() => import("./components/LandBranch"));

type IdleWindow = Window & { requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number; cancelIdleCallback?: (handle: number) => void };

type RouteState = { item?: CatalogItem } | null;

const PERSONAL_RAIL_SIZE = 8;

const NOT_FOR_SALE_HINT = "This item isn't listed for sale right now. Get notified when it becomes available.";
function rarityTip(rarity: string): string {
  const max = MAX_SUPPLY[rarity.toLowerCase()];
  return max ? `${rarityLabel(rarity)} rarity \u2014 only ${max.toLocaleString("en-US")} will ever exist` : rarityDescription(rarity);
}

function genderLabel(gender: CatalogItem["gender"]): string | null {
  if (gender === "male") return t("itemDetail.genderMale");
  if (gender === "female") return t("itemDetail.genderFemale");
  if (gender === "unisex") return t("itemDetail.genderUnisex");
  return null;
}

function categoryLabel(item: Pick<CatalogItem, "category" | "wearableCategory">): string {
  if (item.wearableCategory) return item.wearableCategory.replace(/_/g, " ");
  return item.category === "emote" ? t("itemDetail.categoryEmote") : item.category === "wearable" ? t("itemDetail.categoryWearable") : item.category;
}

function stub(contractAddress: string, itemId: string | null, tokenId: string | null, chainId: number): CatalogItem {
  return {
    id: `${contractAddress}-${tokenId ?? itemId}`,
    name: "",
    creator: "",
    contractAddress,
    itemId,
    category: "wearable",
    rarity: "common",
    network: "MATIC",
    chainId,
    thumbnail: "",
    priceCredits: 0,
    gender: null,
    isSmart: false,
    ...(tokenId ? { tokenId } : {}),
  };
}

function balanceCents(body: unknown): UsdCents | null {
  const usd = (body as { usd?: { balanceCents?: unknown } } | null)?.usd?.balanceCents;
  const n = typeof usd === "bigint" ? Number(usd) : typeof usd === "string" ? Number(usd) : usd;
  return parseUsdCents(n);
}

type ReelPhoto = { id: string; url: string; thumbnailUrl: string; userName: string; userAddress: string; place: string; placeId: string; dateTime: string; people: number };
type ReelImage = {
  id: string;
  url: string;
  thumbnailUrl: string;
  metadata?: { userName?: string; userAddress?: string; dateTime?: string; placeId?: string; scene?: { name?: string }; visiblePeople?: Array<{ userName?: string; userAddress?: string; wearables?: string[] }> };
};
const REEL_PAGE = 50;
const REEL_SHOWN = 10;
const REEL_MIN = 2;
const REEL_TEXT = { title: "Spotted in Decentraland", subtitle: "See how the community styles it", prev: "Previous photos", next: "More photos" };

function rankReel(photos: ReelPhoto[]): ReelPhoto[] {
  const byAuthor = new Map<string, number>();
  const byPlace = new Map<string, number>();
  const seen = new Set<string>();
  const out: ReelPhoto[] = [];
  for (const p of [...photos].sort((a, b) => a.people - b.people || Number(b.dateTime) - Number(a.dateTime))) {
    const author = p.userAddress.toLowerCase();
    const place = p.placeId || p.place;
    if (seen.has(`${author}@${place}`) || (byAuthor.get(author) ?? 0) >= 2 || (byPlace.get(place) ?? 0) >= 2) continue;
    seen.add(`${author}@${place}`);
    byAuthor.set(author, (byAuthor.get(author) ?? 0) + 1);
    byPlace.set(place, (byPlace.get(place) ?? 0) + 1);
    out.push(p);
    if (out.length === REEL_SHOWN) break;
  }
  return out;
}

async function fetchItemReel(key: string, signal?: AbortSignal): Promise<ReelPhoto[]> {
  const res = await fetch(`${serviceBase("cameraReel")}/api/wearables/${key}/images?limit=${REEL_PAGE}`, { signal });
  if (!res.ok) throw new Error(`fetchItemReel ${res.status}`);
  const body = (await res.json()) as { images?: ReelImage[] };
  const photos = (body.images ?? []).flatMap((img): ReelPhoto[] => {
    const m = img.metadata;
    if (!m) return [];
    return [{ id: img.id, url: img.url, thumbnailUrl: img.thumbnailUrl, userName: m.userName ?? "", userAddress: m.userAddress ?? "", place: m.scene?.name ?? "", placeId: m.placeId ?? "", dateTime: m.dateTime ?? "", people: m.visiblePeople?.length ?? 0 }];
  });
  return rankReel(photos);
}

function photoDate(dateTime: string): string {
  const seconds = Number(dateTime);
  return Number.isFinite(seconds) && seconds > 0 ? new Intl.DateTimeFormat("en-US", { dateStyle: "medium" }).format(new Date(seconds * 1000)) : "";
}

function PhotoReel({ contractAddress, itemId }: { contractAddress: string; itemId: string | null }) {
  const key = contractAddress && itemId ? `${contractAddress.toLowerCase()}-${itemId}` : null;
  const q = useShopQuery(key ? ["item-reel", key] : null, (signal) => fetchItemReel(key!, signal), { staleMs: 10 * 60_000 });
  const track = useRef<HTMLDivElement>(null);
  const photos = q.data ?? [];
  if (photos.length < REEL_MIN) return null;
  const scroll = (dir: 1 | -1) => track.current?.scrollBy({ left: dir * track.current.clientWidth * 0.8, behavior: "smooth" });
  return (
    <section className="shop-reel" data-testid="photo-reel">
      <div className="shop-reel__head">
        <h2 className="shop-reel__title">{REEL_TEXT.title}</h2>
        <p className="shop-reel__sub">{REEL_TEXT.subtitle}</p>
      </div>
      <div className="shop-reel__strip">
        <div className="shop-reel__track" ref={track} data-testid="photo-reel-track">
          {photos.map((p) => {
            const date = photoDate(p.dateTime);
            return (
              <a key={p.id} className="shop-reel__tile" href={p.url} target="_blank" rel="noopener noreferrer" data-testid="photo-reel-shot" aria-label={`${p.userName} ${p.place}`.trim()}>
                <img src={p.thumbnailUrl} alt="" loading="lazy" />
                <span className="shop-reel__meta">
                  <span className="shop-reel__face" aria-hidden>{(p.userName.trim()[0] || "?").toUpperCase()}</span>
                  <span className="shop-reel__names">
                    <span className="shop-reel__who">{p.userName}</span>
                    <span className="shop-reel__where">
                      {p.place}
                      {date ? ` · ${date}` : ""}
                    </span>
                  </span>
                </span>
              </a>
            );
          })}
        </div>
        <button type="button" className="shop-reel__nav" data-side="left" onClick={() => scroll(-1)} aria-label={REEL_TEXT.prev}>
          <Icon name="carousel-arrow" size={48} />
        </button>
        <button type="button" className="shop-reel__nav" data-side="right" onClick={() => scroll(1)} aria-label={REEL_TEXT.next}>
          <Icon name="carousel-arrow" size={48} />
        </button>
      </div>
    </section>
  );
}

function ClampedDescription({ text }: { text: string }) {
  const ref = useRef<HTMLParagraphElement>(null);
  const [expanded, setExpanded] = useState(false);
  const [overflows, setOverflows] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      if (!el.hasAttribute("data-expanded")) setOverflows(el.scrollHeight > el.clientHeight + 1);
    };
    if (typeof ResizeObserver === "undefined") {
      measure();
      return;
    }
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  return (
    <>
      <p ref={ref} data-expanded={expanded || undefined}>{text}</p>
      {overflows || expanded ? (
        <button type="button" className="shop-detail__more" onClick={() => setExpanded((v) => !v)}>
          {expanded ? t("itemDetail.showLess") : t("itemDetail.readMore")}
        </button>
      ) : null}
    </>
  );
}

export function ItemDetailRoute() {
  const { pathname } = useLocation();
  return (
    <EnsureQueryClient>
      <ItemDetail key={pathname} />
    </EnsureQueryClient>
  );
}

export default function ItemDetail() {
  const params = useParams<{ contractAddress: string; itemId?: string; tokenId?: string }>();
  const location = useLocation();
  const navigate = useNavigate();
  const wallet = useShopWallet();
  const { session, account } = wallet;
  const launch = usePurchaseLauncher();
  const buysInPlace = useBuysInPlace();
  // Resales, bids, owner actions, LAND, owners and sales are the Marketplace: on only for a web3 wallet session
  // while the rollout is on (market/access.tsx). Off, the page is the old shop's: the item and its primary sale.
  const marketplace = useMarketplace();

  const contractAddress = (routeSegment(params.contractAddress) ?? "").toLowerCase();
  const routeItemId = routeSegment(params.itemId) ?? null;
  const routeTokenId = routeSegment(params.tokenId) ?? null;
  const isTokenRoute = !!routeTokenId;
  const pageItemId = routeItemId ?? itemIdFromTokenId(routeTokenId);
  const validContract = !!parseEvmAddress(contractAddress);

  const seed = useMemo<CatalogItem>(() => {
    const passed = (location.state as RouteState)?.item;
    const base = passed && sameAddress(passed.contractAddress, contractAddress) ? passed : stub(contractAddress, pageItemId, routeTokenId, 137);
    return isTokenRoute ? { ...base, tokenId: routeTokenId!, itemId: base.itemId ?? pageItemId } : { ...base, tokenId: undefined, itemId: routeItemId ?? base.itemId };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Without the Marketplace the item's price is its creator's primary sale only: never a resale in its place.
  const listingScope = marketplace ? "all" : "primary";
  const listingQ = useShopQuery(
    !isTokenRoute && validContract && pageItemId ? itemListingKey(contractAddress, pageItemId, listingScope) : null,
    (signal) => (marketplace ? fetchUnifiedListingForItem : fetchPrimaryListingForItem)(contractAddress, pageItemId!, shopReads(signal)),
    // Pending to on (every web3 visitor with the rollout on): the primary answer stays on screen until the wider one
    // lands. Never the other way: a resale read under the Marketplace is dropped the moment it is off.
    { staleMs: 0, keepPrevious: marketplace },
  );
  const metaQ = useShopQuery(validContract && pageItemId ? ["item-meta", contractAddress, pageItemId] : null, (signal) => fetchItemMeta(contractAddress, pageItemId!, shopReads(signal)), { staleMs: 5 * 60_000 });
  const tokenQ = useShopQuery(isTokenRoute && validContract ? ["token", contractAddress, routeTokenId] : null, (signal) => fetchTokenById(contractAddress, routeTokenId!, shopReads(signal)), { staleMs: 0 });
  const ownedQ = useShopQuery(isTokenRoute && validContract && account ? ["owned-token", contractAddress, routeTokenId, account] : null, (signal) => fetchOwnedToken(account!, contractAddress, routeTokenId!, shopReads(signal)), { staleMs: 0 });
  const collectionQ = useShopQuery(validContract ? ["collection-meta", contractAddress] : null, (signal) => fetchCollection(contractAddress, shopReads(signal)), { staleMs: 5 * 60_000 });
  const resalesQ = useShopQuery(marketplace && validContract && pageItemId ? ["item-resales", contractAddress, pageItemId] : null, (signal) => fetchItemResales(contractAddress, pageItemId!, shopReads(signal)), { staleMs: 0 });
  const classicQ = useShopQuery(marketplace && validContract && pageItemId ? ["classic-orders", contractAddress, pageItemId] : null, (signal) => fetchClassicItemOrders(contractAddress, pageItemId!, shopReads(signal)), { staleMs: 0 });
  const ownedCountQ = useShopQuery(!isTokenRoute && validContract && account && routeItemId ? ["owned-count", contractAddress, routeItemId, account] : null, (signal) => fetchOwnedItemCount(account!, contractAddress, routeItemId!, shopReads(signal)), { staleMs: 30_000 });

  const listing = isTokenRoute ? null : (listingQ.data ?? null);
  const meta = metaQ.data ?? null;
  const token = ownedQ.data ?? tokenQ.data ?? null;
  const tokenResale: UnifiedListing | null = isTokenRoute ? ((resalesQ.data ?? []).find((r) => r.tokenId === routeTokenId) ?? null) : null;

  const current: CatalogItem = useMemo(() => {
    let item: CatalogItem = { ...seed };
    if (listing) item = { ...item, ...listing, tokenId: undefined, itemId: routeItemId ?? listing.itemId };
    if (token) {
      item = {
        ...item,
        id: token.id,
        name: item.name || token.name,
        contractAddress: token.contractAddress,
        itemId: token.itemId ?? item.itemId,
        tokenId: token.tokenId,
        issuedId: token.issuedId ?? item.issuedId,
        category: token.category || item.category,
        rarity: token.rarity ?? item.rarity,
        network: token.network,
        chainId: token.chainId,
        thumbnail: item.thumbnail || token.image,
        urn: item.urn ?? token.urn,
        seller: token.owner,
        tradeId: tokenResale?.tradeId ?? token.tradeId ?? undefined,
        listingType: "secondary",
        manaWei: tokenResale?.manaWei ?? token.orderPriceWei ?? null,
        priceCredits: 0,
        onSale: token.isOnSale || !!tokenResale,
        available: undefined,
      };
    } else if (tokenResale) {
      item = {
        ...item,
        id: tokenResale.id,
        name: item.name || tokenResale.name,
        contractAddress: tokenResale.contractAddress,
        itemId: tokenResale.itemId ?? item.itemId,
        tokenId: routeTokenId!,
        issuedId: tokenResale.issuedId ?? item.issuedId,
        category: tokenResale.category || item.category,
        rarity: tokenResale.rarity ?? item.rarity,
        network: tokenResale.network,
        chainId: tokenResale.chainId,
        thumbnail: item.thumbnail || tokenResale.thumbnail,
        urn: item.urn ?? tokenResale.urn,
        seller: tokenResale.seller,
        tradeId: tokenResale.tradeId,
        listingType: "secondary",
        manaWei: tokenResale.manaWei,
        priceCredits: 0,
        onSale: true,
        available: undefined,
      };
    }
    if (meta) {
      item = {
        ...item,
        name: item.name || meta.name || "",
        thumbnail: item.thumbnail || meta.thumbnail || "",
        isSmart: meta.isSmart || item.isSmart,
        urn: item.urn ?? meta.urn ?? undefined,
        wearableCategory: item.wearableCategory ?? meta.wearableCategory ?? undefined,
        gender: item.gender ?? meta.gender,
        creator: item.creator || meta.creator || "",
        rarity: item.rarity !== "common" ? item.rarity : (meta.rarity ?? item.rarity),
        category: meta.category && item.category === "wearable" && !item.name ? meta.category : item.category,
        chainId: token ? item.chainId : (meta.chainId ?? item.chainId),
        network: token ? item.network : (meta.network ?? item.network),
        available: isTokenRoute ? undefined : (item.available ?? meta.available ?? undefined),
      };
    }
    if (!item.creator && collectionQ.data?.creator) item = { ...item, creator: collectionQ.data.creator };
    return item;
  }, [seed, listing, token, tokenResale, meta, collectionQ.data, routeItemId, routeTokenId, isTokenRoute]);

  const asset: AssetId | null = useMemo(() => {
    const contract = parseEvmAddress(current.contractAddress);
    if (!contract) return null;
    try {
      if (isTokenRoute) return tokenAsset(current.chainId, contract, routeTokenId!);
      return pageItemId ? itemAsset(current.chainId, contract, pageItemId) : null;
    } catch {
      return null;
    }
  }, [current.contractAddress, current.chainId, isTokenRoute, routeTokenId, pageItemId]);

  const legacyOrder = isTokenRoute && !tokenResale?.tradeId ? (token?.legacyOrder ?? null) : null;
  const listingRef: CartListingRef = useMemo(
    () => ({
      ...(current.tradeId ? { tradeId: current.tradeId } : {}),
      ...(current.acquisition ? { acquisition: current.acquisition } : {}),
      ...(legacyOrder ? { orderId: legacyOrder.id } : {}),
    }),
    [current.tradeId, current.acquisition, legacyOrder],
  );
  // A token's sale is always a resale (or a LAND order): the Marketplace's, so without it the token is not for sale here.
  const forSale = isTokenRoute ? marketplace && !!current.onSale : isListingForSale(current);
  const queries: OfferQuery[] = useMemo(
    () => (asset && forSale ? [{ key: offerQueryKey(asset, listingRef), asset, listing: listingRef }] : []),
    [asset, forSale, listingRef],
  );
  const offers = useOffers(queries, session, wallet.revision);
  const services = useShopServices();
  const offer = queries[0] ? (offers.offers[queries[0].key] ?? null) : null;

  const creditsQ = useShopQuery(account && session.kind !== "signedOut" ? ["credits-balance", account] : null, (signal) => shopClient().credits.balance(account!, { signal }), { staleMs: 30_000 });
  const creditsBalance = creditsQ.data ? balanceCents(creditsQ.data) : null;
  const manaChain = (offer ? offerSettlementKey(offer, "mana")?.chainId : null) ?? current.chainId;
  // The checkout's own read (one key, one cache): Buy now's dialog and the cart then show it without asking again.
  const manaQ = useManaBalance(session.kind === "web3" ? account : null, manaChain);
  const manaBalance = manaQ.data != null ? (manaQ.data as ManaWei) : null;

  const urnForTraits = meta?.urn ?? current.urn ?? itemUrn(current);
  const vrmQ = useShopQuery(urnForTraits && current.category === "wearable" ? ["item-vrm", urnForTraits] : null, () => fetchVrmExportBlocked(urnForTraits!), { staleMs: 30 * 60_000 });
  const videoQ = useShopQuery(current.isSmart && pageItemId ? ["item-video", contractAddress, pageItemId] : null, (signal) => fetchItemVideoUrl(contractAddress, pageItemId!, signal), { staleMs: 30 * 60_000 });
  const permissionsQ = useShopQuery(current.isSmart && urnForTraits ? ["item-permissions", urnForTraits] : null, (signal) => fetchSmartWearableRequiredPermissions(urnForTraits!, signal), { staleMs: 30 * 60_000 });

  // The anchor: the network and catalogue item ID of what the page shows, from the row that names it (lib/railIdentity).
  // Ethereum and Polygon contracts can share an address, so the rail reads and leaves out this network's item only.
  const passedItem = useMemo(() => {
    const passed = (location.state as RouteState)?.item;
    if (!passed || !sameAddress(passed.contractAddress, contractAddress)) return null;
    return (isTokenRoute ? passed.tokenId === routeTokenId : passed.itemId === routeItemId) ? passed : null;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const { network: railNetwork, itemId: railItemId } = useMemo(
    () =>
      railIdentity({
        routeItemId,
        routeTokenId,
        shown: isTokenRoute ? [token, tokenResale] : [listing],
        passed: passedItem,
        // Read by the item ID a token ID shifts to, which an Ethereum token's isn't.
        meta: isTokenRoute ? null : meta,
      }),
    [routeItemId, routeTokenId, isTokenRoute, token, tokenResale, listing, passedItem, meta],
  );
  const railAnchor = useMemo(
    () => ({ id: current.id, contractAddress, itemId: railItemId, tokenId: routeTokenId ?? undefined, network: railNetwork }),
    [current.id, contractAddress, railItemId, routeTokenId, railNetwork],
  );
  const collectionItemsQ = useShopQuery(validContract ? ["rail-collection", contractAddress] : null, (signal) => fetchCollectionItems(contractAddress, { first: 20 }, shopReads(signal)), { staleMs: 60_000 });
  const siblingsSettled = !!collectionItemsQ.data || !!collectionItemsQ.error;
  const collectionCount = useMemo(() => mergeSuggestions({ collection: collectionItemsQ.data?.items ?? [] }, railAnchor).items.length, [collectionItemsQ.data, railAnchor]);
  const needsPadding = siblingsSettled && collectionCount < SUGGESTIONS_TARGET;
  const railCreator = current.creator || null;
  const creatorItemsQ = useShopQuery(needsPadding && railCreator ? ["rail-creator", railCreator.toLowerCase()] : null, (signal) => fetchCatalogItems({ creator: railCreator!, isOnSale: true, first: 30 }, shopReads(signal)), { staleMs: 5 * 60_000 });
  const creatorSettled = !railCreator || !!creatorItemsQ.data || !!creatorItemsQ.error;
  const withCreatorCount = useMemo(
    () => mergeSuggestions({ collection: collectionItemsQ.data?.items ?? [], creator: creatorItemsQ.data?.items ?? [] }, railAnchor).items.length,
    [collectionItemsQ.data, creatorItemsQ.data, railAnchor],
  );
  const relatedQ = useShopQuery(
    // It waits for a row that names the network and the item: the page's placeholder names neither.
    needsPadding && creatorSettled && withCreatorCount < SUGGESTIONS_TARGET && validContract && railItemId && railNetwork
      ? ["rail-related", contractAddress, railItemId, railNetwork, SUGGESTIONS_TARGET, listingScope]
      : null,
    // A resale card is the Marketplace's: without it the rail suggests primary sales only.
    (signal) => fetchRelatedItems(contractAddress, railItemId!, { first: SUGGESTIONS_TARGET, listingType: listingTypeFor(marketplace), network: railNetwork }, shopReads(signal)),
    { staleMs: 60_000 },
  );
  const rail = useMemo(
    () => mergeSuggestions({ collection: collectionItemsQ.data?.items ?? [], creator: creatorItemsQ.data?.items ?? [], related: relatedQ.data ?? [] }, railAnchor),
    [collectionItemsQ.data, creatorItemsQ.data, relatedQ.data, railAnchor],
  );

  const personalExclude = useMemo(() => (pageItemId ? [`${contractAddress}-${pageItemId}`] : undefined), [contractAddress, pageItemId]);
  const cardInput = cartInputFor(current, "item_detail");
  const nextContract = cardInput?.asset.contract;
  const nextItemId = cardInput?.asset.token.kind === "item" ? cardInput.asset.token.itemId : null;
  const nextCartItem = useMemo(() => (forSale && nextContract && nextItemId ? { contractAddress: nextContract, itemId: nextItemId } : null), [forSale, nextContract, nextItemId]);
  const personal = useSuggestedForYou(SUGGESTED_RAIL_SIZE, { exclude: personalExclude, show: PERSONAL_RAIL_SIZE, nextCartItem });
  const personalHidden = suggestedHiddenReason({
    enabled: personal.enabled,
    hasSignal: personal.hasSignal,
    isLoading: personal.isLoading,
    isError: personal.isError,
    personalized: personal.result?.personalized,
    rowCount: personal.result?.data?.length ?? 0,
  });

  const cartLines = useCart((s) => s.lines);
  const cartInput = cardInput ? { ...cardInput, listing: listingRef } : null;
  const cartLine = cartInput ? cartLines.find((l) => l.asset.contract === cartInput.asset.contract && JSON.stringify(l.asset.token) === JSON.stringify(cartInput.asset.token) && (l.listing.tradeId ?? "") === (cartInput.listing.tradeId ?? "")) : undefined;
  const stockCap = isTokenRoute ? 1 : typeof current.available === "number" ? current.available : Infinity;
  const atStockCap = !!cartLine && cartLine.quantity >= stockCap;

  const saleActive = useSaleActive({ priceCredits: current.priceCredits, compareAtCredits: current.compareAtCredits, saleEndsAt: current.saleEndsAt });
  const [rarityAnchor, setRarityAnchor] = useState<HTMLElement | null>(null);
  const [availabilityAnchor, setAvailabilityAnchor] = useState<HTMLSpanElement | null>(null);
  const [resaleListOpen, setResaleListOpen] = useState(false);
  const [buyingOrder, setBuyingOrder] = useState<{ order: LegacyOrderRef; quoted: ManaWei | null } | null>(null);
  // An order that went out (confirmed, or still confirming) has the page read again once its dialog closes, or the page
  // unmounts, not while it shows: the read drops the token until it answers, and would take the dialog with it.
  const { arm: readOrderAgainOnClose, fire: readIfOrdered } = useReadOnClose(invalidateShopQueries);
  const closeOrderBuy = () => {
    setBuyingOrder(null);
    readIfOrdered();
  };
  const [buyingMixed, setBuyingMixed] = useState<{ line: CartAddInput; offer: PurchaseOffer; mixed: MixedPayment } | null>(null);
  // Buy now's dialog (upstream's BuyModal); `resume` when the page is back from the credits top-up it started. The query
  // alone opens nothing: only this tab's record of the purchase this account confirmed does (credits/returns.ts).
  const [buyNow, setBuyNow] = useState<{ resume: Pick<BuyNowReturn, "account" | "lineId" | "credits"> | null } | null>(null);
  useEffect(() => {
    const search = new URLSearchParams(location.search);
    if (search.get("buy") !== "resume" || session.kind === "signedOut" || !account) return;
    search.delete("buy");
    const rest = search.toString();
    navigate({ pathname: location.pathname, search: rest ? `?${rest}` : "" }, { replace: true, state: location.state });
    // The credits page names the order it credited: only that order's top-up may finish the purchase.
    const order = (location.state as { topUpOrder?: unknown } | null)?.topUpOrder;
    const handoff = takeBuyNowReturn(location.pathname, account, typeof order === "string" ? order : null);
    if (handoff) setBuyNow({ resume: { account: handoff.account, lineId: handoff.lineId, credits: handoff.credits } });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [location.search, session.kind, account]);
  // A LAND token's page is LandBranch: fetch it with the token. Signed in, a buy click opens a dialog over the page:
  // fetch the dialogs once the browser is idle, so the click does not wait for their code.
  const landToken = isTokenRoute && !!landCategoryOf(contractAddress);
  useEffect(() => {
    if (landToken) void LandBranch.preload();
  }, [landToken]);
  const buysOverPage = buysInPlace && session.kind !== "signedOut";
  useEffect(() => {
    if (!buysOverPage) return;
    const preload = () => {
      void BuyModal.preload();
      void CombinedBuy.preload();
      if (isTokenRoute) void LegacyOrderBuy.preload();
    };
    const w = window as IdleWindow;
    if (w.requestIdleCallback) {
      const handle = w.requestIdleCallback(preload, { timeout: 3000 });
      return () => w.cancelIdleCallback?.(handle);
    }
    const timer = window.setTimeout(preload, 1000);
    return () => window.clearTimeout(timer);
  }, [buysOverPage, isTokenRoute]);
  const viewed = useRef<string | null>(null);
  useEffect(() => {
    if (!current.name || viewed.current === current.id) return;
    viewed.current = current.id;
    recordViewed(current);
  }, [current]);

  const identityError = isTokenRoute ? tokenQ.error : listingQ.error && metaQ.error ? metaQ.error : null;
  const unavailable = indexUnavailable(identityError) ?? indexUnavailable(listingQ.error);
  const stillResolving = (isTokenRoute ? tokenQ.isLoading : listingQ.isLoading || metaQ.isLoading) && !current.name;
  const notFound = !validContract || (!current.name && !stillResolving && !identityError);
  useSeo({ title: notFound ? t("itemDetail.notAvailableTitle") : current.name || null });

  if (notFound) {
    return (
      <div className="shop-page" data-testid="item-not-found">
        <EmptyState
          appearance="shop"
          titleAs="h2"
          icon={<Icon name="cart" size={44} />}
          title={t("itemDetail.notAvailableTitle")}
          subtitle={t("itemDetail.notAvailableBody")}
          actions={<Button size="md" onClick={() => navigate(`${SHOP_BASE}/items`)}>{t("notFound.cta")}</Button>}
        />
      </div>
    );
  }
  if (identityError && !current.name) {
    return (
      <div className="shop-page" data-testid="item-error">
        {unavailable ? (
          <IndexNotice freshness={unavailable} what={t("itemDetail.itemFallback")} onRetry={() => (isTokenRoute ? tokenQ.refetch() : (listingQ.refetch(), metaQ.refetch()))} />
        ) : (
          <div className="shop-page__error" role="alert">
            <p>{t("itemDetail.loadError")}</p>
            <Button variant="secondary" size="sm" onClick={() => (isTokenRoute ? tokenQ.refetch() : (listingQ.refetch(), metaQ.refetch()))}>
              {t("loadMore.retry")}
            </Button>
          </div>
        )}
      </div>
    );
  }

  const rarity = current.rarity || "common";
  const gender = genderLabel(current.gender);
  const catIco = categoryIcon(current);
  const genderIco = genderIcon(current.gender);
  const itemHref = isTokenRoute ? tokenRoute(contractAddress, routeTokenId!) : itemRoute(contractAddress, pageItemId ?? "");
  const eligibility = cardEligibility(current, session);
  const listingPrice = eligibility
    ? {
        eligibility,
        credits: eligibility.allowed.includes("credits") && current.priceCredits > 0 ? current.priceCredits : null,
        mana: parseManaWei(current.manaWei ?? null),
        chainId: current.chainId,
      }
    : null;
  const showCompareAt = saleActive && !!eligibility?.allowed.includes("credits") && current.compareAtCredits != null;
  // Signed in, an item Credits can pay for is bought over the page, as upstream's, in every host today (the Explorer's
  // native shop included, as upstream's web view). A MANA-only resale keeps the payment choice on the page, and so would
  // a host that installs its own purchase flow (ShopPurchaseProvider, none does yet).
  const inPlace = buysInPlace && session.kind !== "signedOut" && !!cartInput && !!eligibility?.allowed.includes("credits");
  const supply = isTokenRoute ? null : (current.available ?? null);
  const maxSupply = MAX_SUPPLY[rarity.toLowerCase()];
  const outOfStock = !isTokenRoute && supply === 0;
  const unitsLeft = showCompareAt ? saleUnitsHint(current.saleUnitsLeft) : null;
  const owns = isTokenRoute && !!ownedQ.data;
  const ownedCount = ownedCountQ.data ?? 0;
  const description = meta?.description ?? "";
  const utility = meta?.utility ?? null;
  const network = current.chainId === 1 || current.chainId === 11_155_111 ? "ethereum" : "polygon";
  const resales = (resalesQ.data ?? []).filter((r) => r.tokenId !== routeTokenId || !isTokenRoute);
  const params2 = { contractAddress, tokenId: routeTokenId ?? "" };

  const orderQuote = offer ? offerQuote(offer, "mana") : null;
  const onBuy = (method: PaymentMethod, _offer?: unknown, mixed?: MixedPayment) => {
    if (!cartInput) return;
    if (mixed && method === "mana" && offer) {
      setBuyingMixed({ line: cartInput, offer, mixed });
      return;
    }
    if (legacyOrder && method === "mana" && offer && offerSettlementKey(offer, "mana")?.call.kind === "one") {
      setBuyingOrder({ order: legacyOrder, quoted: orderQuote?.method === "mana" ? orderQuote.amount : null });
      return;
    }
    launch({ line: cartInput, method, offer }, (to) => navigate(to));
  };
  const onAddToCart = (method: PaymentMethod | null) => {
    if (!cartInput) return;
    launch({ line: cartInput, method, offer, intent: "add" }, (to) => navigate(to));
  };

  const favItemId = pageItemId && current.name && !["parcel", "estate"].includes(current.category) ? pageItemId : null;
  const hasResales = resales.length > 0 || (classicQ.data?.length ?? 0) > 0;
  const isLand = current.category === "parcel" || current.category === "estate";
  const canBuyResale = marketplace && !!pageItemId && !isLand;
  const showResales = canBuyResale && ((hasResales && !isTokenRoute) || resaleListOpen);
  const bidHref = isTokenRoute ? shopPath("tokenBid", params2) : shopPath("itemBid", { contractAddress, itemId: pageItemId ?? "" });
  const stock = supply !== null && maxSupply ? { supply, max: maxSupply } : null;
  const siblings = collectionItemsQ.data?.items ?? [];
  const sibling = pageItemId ? siblings.find((s) => s.itemId === pageItemId) : undefined;
  const traitRows = [current, meta, sibling].filter(Boolean) as Array<Pick<CatalogItem, "emoteLoop" | "emoteHasSound" | "emoteHasProps">>;
  const emoteTraits = {
    emoteLoop: traitRows.find((r) => r.emoteLoop != null)?.emoteLoop,
    emoteHasSound: traitRows.find((r) => r.emoteHasSound !== undefined)?.emoteHasSound,
    emoteHasProps: traitRows.find((r) => r.emoteHasProps !== undefined)?.emoteHasProps,
  };
  // Upstream's collectionPending: the collection badge holds its place while the name is on its way; a settled
  // empty answer shows nothing rather than a hanging shimmer.
  const collectionPending = validContract && !collectionQ.data?.name && collectionQ.isLoading;
  const showCreator = !!current.creator && network !== "ethereum" && (!isTokenRoute || isLand);
  const showOwner = isTokenRoute && isLand && !!current.seller;
  const collectionThumbs = siblings.map((s) => s.thumbnail).filter(Boolean).slice(0, 4);

  return (
    <div className="shop-page shop-detail shop-pdp" data-route={isTokenRoute ? "token" : "item"}>
      <nav className="shop-pdp__crumbs" aria-label={t("itemDetail.breadcrumbAria")}>
        <Link to={`${SHOP_BASE}/items`}>{t("nav.collectibles")}</Link>
        <span aria-hidden>/</span>
        <span aria-current="page">{current.name || t("itemDetail.itemFallback")}</span>
      </nav>

      <div className="shop-detail__main" style={{ "--glow-rgb": rarityGlowRgb(rarity), "--glow-core": rarityGlowCoreRgb(rarity) } as CSSProperties}>
        <div className="shop-detail__preview" data-testid="item-preview">
          {current.name ? <ItemPreview item={current} /> : <div aria-busy="true" aria-label={t("itemDetail.previewLoading")} />}
          {favItemId ? <FavoriteButton contractAddress={contractAddress} itemId={favItemId} name={current.name} placement="preview" /> : null}
          <div className="shop-detail__preview-actions">
            {videoQ.data ? (
              <a className="shop-pdp__pill" href={videoQ.data} target="_blank" rel="noopener noreferrer" data-testid="play-showcase">
                <Icon name="play" size={18} /> {t("itemDetail.playShowcase")}
              </a>
            ) : null}
          </div>
        </div>

        <div className="shop-detail__info" data-testid="item-info">
          {!current.name ? (
            <div className="shop-pdp__skel" aria-hidden>
              <span className="shop-pdp__skel-title" />
              <div className="shop-pdp__skel-chips">
                <span />
                <span />
                <span />
              </div>
              <span className="shop-pdp__skel-line" />
              <span className="shop-pdp__skel-line" />
              <span className="shop-pdp__skel-line" data-short />
              <hr className="shop-detail__divider" />
              <span className="shop-pdp__skel-price" />
              <span className="shop-pdp__skel-btn" />
            </div>
          ) : (
            <>
              {showCompareAt ? <SaleTag pct={saleDiscountPct(current.compareAtCredits!, current.priceCredits)} size="lg" testId="detail-sale-badge" /> : null}
              <div className="shop-pdp__head">
                <h1 className="shop-pdp__title">
                  {current.name}
                  {isTokenRoute && current.issuedId ? ` #${current.issuedId}` : ""}
                </h1>
                {favItemId ? <FavoriteButton contractAddress={contractAddress} itemId={favItemId} name={current.name} placement="title" /> : null}
              </div>
              <div className="shop-detail__chips">
                <Tooltip anchor={rarityAnchor} label={rarityTip(rarity)} side="top" keepInViewport maxWidth={240} arrow tipClassName="shop-pdp__tip">
                  {rarityHref(rarity) ? (
                    <Link ref={setRarityAnchor} className="shop-detail__chip" data-variant="rarity" to={rarityHref(rarity)!} style={{ "--chip-bg": rarityCardPalette(rarity).label } as CSSProperties} data-testid="detail-rarity-link">
                      {rarityLabel(rarity)}
                    </Link>
                  ) : (
                    <span ref={setRarityAnchor} className="shop-detail__chip" data-variant="rarity" tabIndex={0} style={{ "--chip-bg": rarityCardPalette(rarity).label } as CSSProperties}>
                      {rarityLabel(rarity)}
                    </span>
                  )}
                </Tooltip>
                {categoryHref(current) ? (
                  <Link className="shop-detail__chip" to={categoryHref(current)!} title={t("filter.browseByCategory", { category: categoryLabel(current) })} data-testid="detail-category-link">
                    {catIco ? <Icon name={catIco} size={18} /> : null}
                    {categoryLabel(current)}
                  </Link>
                ) : (
                  <span className="shop-detail__chip">
                    {catIco ? <Icon name={catIco} size={18} /> : null}
                    {categoryLabel(current)}
                  </span>
                )}
                {gender ? (
                  <span className="shop-detail__chip">
                    {genderIco ? <Icon name={genderIco} size={18} /> : null}
                    {gender}
                  </span>
                ) : null}
                {current.isSmart ? (
                  <Link className="shop-detail__chip" to={smartHref()} title={t("filter.browseBySmart")} data-testid="detail-smart">
                    <Icon name="smart" size={18} />
                    {t("itemDetail.smart")}
                  </Link>
                ) : null}
                {emoteTraits.emoteLoop != null ? (
                  <span className="shop-detail__chip" data-testid="detail-play-mode">
                    <Icon name={emoteTraits.emoteLoop ? "play-loop" : "play-once"} size={18} />
                    {emoteTraits.emoteLoop ? t("itemDetail.playLoop") : t("itemDetail.playOnce")}
                  </span>
                ) : null}
                {emoteTraits.emoteHasSound ? (
                  <span className="shop-detail__chip" data-testid="detail-sound">
                    <Icon name="sound" size={18} />
                    {t("itemDetail.emoteSound")}
                  </span>
                ) : null}
                {emoteTraits.emoteHasProps ? (
                  <span className="shop-detail__chip" data-testid="detail-props">
                    <Icon name="props" size={18} />
                    {t("itemDetail.emoteProps")}
                  </span>
                ) : null}
                {vrmQ.data ? (
                  <span className="shop-detail__chip" data-variant="blocked" tabIndex={0} title={t("itemDetail.exportBlockedTooltip")} aria-label={t("itemDetail.exportBlockedTooltip")} data-testid="detail-export-blocked">
                    <Icon name="ban" size={16} />
                    {t("itemDetail.exportBlocked")}
                  </span>
                ) : null}
                {utility ? (
                  <span className="shop-detail__chip" data-testid="detail-utility-chip">
                    <Icon name="utility" size={18} />
                    {t("itemDetail.utility")}
                  </span>
                ) : null}
              </div>

              {description || utility ? (
                <div className="shop-detail__desc">
                  {description ? (
                    <div className="shop-pdp__col">
                      <h2 className="shop-detail__label">{t("itemDetail.description")}</h2>
                      <ClampedDescription key={description} text={description} />
                    </div>
                  ) : null}
                  {utility ? (
                    <div className="shop-pdp__col" data-testid="detail-utility">
                      <h2 className="shop-detail__label">{t("itemDetail.utility")}</h2>
                      <p data-expanded>{utility}</p>
                    </div>
                  ) : null}
                  {permissionsQ.data?.length ? (
                    <ul className="shop-detail__permissions" data-testid="detail-permissions">
                      {permissionsQ.data.map((p) => (
                        <li key={p}>{p}</li>
                      ))}
                    </ul>
                  ) : null}
                </div>
              ) : null}

              {showCreator || collectionQ.data?.name || collectionPending || showOwner ? (
                <div className="shop-detail__meta" data-testid="detail-meta">
                  {showCreator ? <DetailCreator address={current.creator} /> : null}
                  {collectionQ.data?.name ? (
                    <DetailCollection contractAddress={contractAddress} name={collectionQ.data.name} thumbnails={collectionThumbs} label={(name) => <>{t("itemDetail.collection")} {name}</>} />
                  ) : collectionPending ? (
                    <ShopBadgeSkeleton testId="collection-loading" />
                  ) : null}
                  {showOwner ? (
                    <div className="shop-pdp__col">
                      <h2 className="shop-detail__label">{t("itemDetail.owner")}</h2>
                      <span className="shop-pdp__owner" data-testid="detail-owner">{shortAddress(current.seller!)}</span>
                    </div>
                  ) : null}
                </div>
              ) : null}

              <hr className="shop-detail__divider" />

              {showCompareAt ? (
                <div className="shop-detail__sale">
                  <span className="shop-detail__was" data-testid="detail-price-was">
                    {t("assetCard.credits", { count: current.compareAtCredits! })}
                  </span>
                  <ShopSaleTimer until={current.saleEndsAt} testId="detail-countdown" />
                  {current.coupon?.checks?.uses ? <ShopOfferStock claimed={current.coupon.used} total={Number(current.coupon.checks.uses)} testId="detail-offer-stock" /> : null}
                  {unitsLeft != null ? <p className="shop-detail__units">{t("assetCard.unitsLeftAtThisPrice", { count: unitsLeft })}</p> : null}
                </div>
              ) : null}

              {owns ? (
                <div className="shop-detail__manage" data-testid="manage-actions">
                  <p>{t("itemDetail.ownToken")}</p>
                  {marketplace ? (
                    <div className="shop-detail__manage-links">
                      {ownedQ.data?.isOnSale ? (
                        <Link data-variant="scrim" to={shopPath("tokenCancel", params2)}>{t("itemDetail.manageCancel")}</Link>
                      ) : (
                        <Link data-variant="dark" to={shopPath("tokenSell", params2)}>{t("itemDetail.manageSell")}</Link>
                      )}
                      <Link data-variant="scrim" to={shopPath("tokenTransfer", params2)}>{t("itemDetail.manageTransfer")}</Link>
                      <div className="shop-detail__manage-more">
                        <Link to={shopPath("tokenBids", params2)}>{t("itemDetail.bids")}</Link>
                        <Link to={shopPath("tokenManage", params2)}>{t("itemDetail.manage")}</Link>
                      </div>
                    </div>
                  ) : null}
                </div>
              ) : forSale && !outOfStock ? (
                <PaymentPanel
                  offer={offer}
                  status={offers.status}
                  listing={listingPrice}
                  session={session}
                  wallet={{
                    account: wallet.account,
                    walletAccount: wallet.walletAccount,
                    chainId: wallet.chainId,
                    pendingChainId: wallet.pendingChainId,
                    accountMismatch: wallet.accountMismatch,
                    onSignIn: wallet.host?.onSignIn,
                    onConnectWallet: wallet.host?.onConnectWallet,
                    onSwitchAccount: wallet.host?.onSwitchAccount,
                    onSwitchNetwork: (id) => void wallet.switchTo(id),
                  }}
                  item={{ name: current.name, href: itemHref }}
                  creditsBalance={creditsBalance}
                  manaBalance={manaBalance}
                  inCart={!!cartLine && isTokenRoute}
                  atStockCap={atStockCap}
                  stock={stock}
                  setupUrl={services.walletSetupUrl}
                  revalidation={offersRevalidation(offers.status, offers.retry)}
                  onRetry={offers.retry}
                  onBuy={onBuy}
                  onAddToCart={onAddToCart}
                  onBuyNow={inPlace ? () => setBuyNow({ resume: null }) : undefined}
                />
              ) : (
                <>
                  <div className="shop-pay__block shop-pdp__nfs">
                    <div className="shop-pay__row">
                      <div className="shop-pay__pricecol">
                        <div className="shop-pay__price" data-variant="none" data-testid="item-price">
                          <span>{outOfStock ? t("itemDetail.soldOut") : t("itemDetail.notForSale")}</span>
                          <Tooltip anchor={availabilityAnchor} label={NOT_FOR_SALE_HINT} side="top" keepInViewport maxWidth={240} arrow tipClassName="shop-pdp__tip">
                            <span ref={setAvailabilityAnchor} className="shop-pay__info" tabIndex={0} role="img" aria-label="Availability information" aria-description={NOT_FOR_SALE_HINT}>
                              <Icon name="info" size={14} />
                            </span>
                          </Tooltip>
                        </div>
                      </div>
                      {stock ? (
                        <div className="shop-pay__stockcol" data-testid="detail-stock">
                          <span className="shop-pay__caption">{t("itemDetail.stock")}</span>{" "}
                          <span className="shop-pay__stock">
                            {stock.supply.toLocaleString("en-US")}/{stock.max.toLocaleString("en-US")}
                          </span>
                          {outOfStock ? (
                            <span className="shop-pay__stock" data-out data-testid="out-of-stock">
                              {t("itemDetail.outOfStock")}
                            </span>
                          ) : null}
                        </div>
                      ) : null}
                    </div>
                  </div>
                  <div className="shop-pdp__ctas">
                    {pageItemId ? <NotifyMe contractAddress={contractAddress} itemId={pageItemId} chainId={current.chainId} /> : null}
                    {canBuyResale ? (
                      <button
                        type="button"
                        className="shop-pdp__textlink"
                        data-testid="buy-resale"
                        aria-controls="shop-resales"
                        onClick={() => {
                          setResaleListOpen(true);
                          requestAnimationFrame(() => document.getElementById("shop-resales")?.scrollIntoView({ behavior: "smooth", block: "start" }));
                        }}
                      >
                        {pdpText("itemDetail.buyResale")}
                      </button>
                    ) : null}
                  </div>
                </>
              )}

              {!owns && isLand && marketplace ? (
                <p className="shop-detail__offer">
                  <Link className="shop-pdp__textlink" to={bidHref} data-testid="make-offer">
                    {t("itemDetail.placeBid")}
                  </Link>
                </p>
              ) : null}

              {!isTokenRoute && ownedCount > 0 ? (
                <p className="shop-detail__own" data-testid="you-own-note">
                  {t("itemDetail.youOwnN", { count: ownedCount })} <Link to={`${SHOP_BASE}/my-items`}>{t("nav.myAssets")}</Link>
                </p>
              ) : null}
            </>
          )}
        </div>
      </div>

      {marketplace && isTokenRoute && (current.category === "parcel" || current.category === "estate") ? (
        <Suspense fallback={null}>
          <LandBranch contractAddress={contractAddress} tokenId={routeTokenId!} viewer={account} />
        </Suspense>
      ) : null}

      {showResales ? (
        <ResaleOffers contractAddress={contractAddress} resales={resales} classic={classicQ.data ?? []} network={network} currentTokenId={routeTokenId ?? undefined} viewer={account} />
      ) : null}

      {/* A token route waits for its token: until then the category is the placeholder's, and LAND has its
          own sales table. */}
      {marketplace && validContract && !isTokenRoute && !isLand && pageItemId ? <ItemOwners contractAddress={contractAddress} itemId={pageItemId} /> : null}
      {marketplace && validContract && !isLand && (isTokenRoute ? routeTokenId && token : pageItemId) ? (
        <LatestSales contractAddress={contractAddress} tokenId={isTokenRoute ? routeTokenId! : undefined} itemId={isTokenRoute ? undefined : pageItemId!} />
      ) : null}

      <SuggestedForYouRow exclude={personalExclude} title={pdpText("itemDetail.becauseYouOwn")} show={PERSONAL_RAIL_SIZE} />
      {personalHidden !== null && rail.items.length > 0 ? (
        <Rail
          title={rail.isCollectionOnly ? t("itemDetail.moreFromCollection") : t("itemDetail.youMightAlsoLike")}
          items={rail.items}
          source="related"
          viewAllTo={rail.isCollectionOnly ? `${SHOP_BASE}/collection/${contractAddress}` : undefined}
          testId="detail-rail"
          variant="collection"
          className="shop-pdp__rail"
        />
      ) : null}

      {!isLand ? <PhotoReel contractAddress={contractAddress} itemId={pageItemId} /> : null}

      <DialogBoundary
        onClose={() => {
          setBuyNow(null);
          setBuyingMixed(null);
          // Through the order dialog's own close: an order that went out before the error still has the page read again.
          closeOrderBuy();
        }}
      >
        <Suspense fallback={null}>
          {buyNow && inPlace && cartInput ? (
            <BuyModal
              line={{ ...cartInput, seen: offer ?? null }}
              returnPath={itemHref}
              resume={buyNow.resume}
              onResumeUsed={() => setBuyNow((b) => (b ? { resume: null } : b))}
              onClose={() => setBuyNow(null)}
            />
          ) : null}
          {buyingMixed ? (
            <CombinedBuy
              line={buyingMixed.line}
              offer={buyingMixed.offer}
              mixed={buyingMixed.mixed}
              onClose={() => setBuyingMixed(null)}
              onDone={() => invalidateShopQueries()}
            />
          ) : null}
          {buyingOrder && routeTokenId ? (
            <LegacyOrderBuy
              name={current.name}
              contractAddress={contractAddress}
              tokenId={routeTokenId}
              order={buyingOrder.order}
              quoted={buyingOrder.quoted}
              onClose={closeOrderBuy}
              onDone={readOrderAgainOnClose}
              onPending={readOrderAgainOnClose}
            />
          ) : null}
        </Suspense>
      </DialogBoundary>
    </div>
  );
}
