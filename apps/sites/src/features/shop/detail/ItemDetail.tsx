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
import { cartLineId } from "@shop/cart/store";
import { sameAsset, type AssetId } from "@shop/model/asset";
import { isPolygon } from "@shop/model/chain";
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
import { cartInputFor } from "@ui/shop/discovery/components/AssetCard";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import { DetailCollection, DetailCreator } from "@ui/shop/detail/components/DetailBadges";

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
import { categoryIcon, genderIcon } from "@ui/shop/discovery/lib/itemIcons";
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
import ItemPreview from "@ui/shop/detail/components/ItemPreview";
import NotifyMe from "./components/NotifyMe";
import { pdpText } from "@shop/detail/lib/copy";
import PaymentPanel from "@ui/shop/detail/components/PaymentPanel";
import ResaleOffers from "./components/ResaleOffers";
import { ItemOwners, LatestSales } from "./components/TradeHistory";
import { itemIdFromTokenId } from "@shop/detail/lib/token-id";
import { railIdentity } from "./lib/railIdentity";
import { DialogBoundary, preloadable } from "./lib/preloadable";
import { itemUrn } from "@shop/detail/lib/urn";
import { fetchVrmExportBlocked } from "@ui/shop/detail/lib/wearable-rules";
import { purchaseIdentity, purchaseReviewKey } from "./lib/purchaseIdentity";
import { offerQueryKey, offersRevalidation, useOffers, type OfferQuery } from "./offers";
import { EnsureQueryClient, useShopServices } from "../checkout/services";
import { useManaBalance } from "@ui/shop/credits/hooks";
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
const CombinedBuy = preloadable(() => import("@ui/shop/detail/components/CombinedBuy"));
const LegacyOrderBuy = preloadable(() => import("@ui/shop/detail/components/LegacyOrderBuy"));
const LandBranch = preloadable(() => import("./components/LandBranch"));

type IdleWindow = Window & { requestIdleCallback?: (cb: () => void, opts?: { timeout: number }) => number; cancelIdleCallback?: (handle: number) => void };

type RouteState = { item?: CatalogItem } | null;

const PERSONAL_RAIL_SIZE = 8;

const NOT_FOR_SALE_HINT = "This item isn't listed for sale right now. Get notified when it becomes available.";
/** A listing whose own rows don't agree on what it sells. */
const PURCHASE_REFUSED = "This listing can't be bought right now. Try again later.";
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
  // The navigation's card for this very item or token (a card for another item at the same contract isn't).
  const passedItem = useMemo(() => {
    const passed = (location.state as RouteState)?.item;
    if (!passed || !sameAddress(passed.contractAddress, contractAddress)) return null;
    return (isTokenRoute ? passed.tokenId === routeTokenId : passed.itemId === routeItemId) ? passed : null;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  // The page's placeholder alone, for when a row names the item and the card isn't that row's asset.
  const stubSeed = useMemo<CatalogItem>(() => {
    const base = stub(contractAddress, pageItemId, routeTokenId, 137);
    return isTokenRoute ? { ...base, tokenId: routeTokenId!, itemId: pageItemId } : { ...base, tokenId: undefined, itemId: routeItemId };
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
  const tokenQ = useShopQuery(isTokenRoute && validContract ? ["token", contractAddress, routeTokenId] : null, (signal) => fetchTokenById(contractAddress, routeTokenId!, shopReads(signal)), { staleMs: 0 });
  const ownedQ = useShopQuery(isTokenRoute && validContract && account ? ["owned-token", contractAddress, routeTokenId, account] : null, (signal) => fetchOwnedToken(account!, contractAddress, routeTokenId!, shopReads(signal)), { staleMs: 0 });
  const collectionQ = useShopQuery(validContract ? ["collection-meta", contractAddress] : null, (signal) => fetchCollection(contractAddress, shopReads(signal)), { staleMs: 5 * 60_000 });
  const ownedCountQ = useShopQuery(!isTokenRoute && validContract && account && routeItemId ? ["owned-count", contractAddress, routeItemId, account] : null, (signal) => fetchOwnedItemCount(account!, contractAddress, routeItemId!, shopReads(signal)), { staleMs: 30_000 });

  const listing = isTokenRoute ? null : (listingQ.data ?? null);
  const token = ownedQ.data ?? tokenQ.data ?? null;
  // The item's resales are read by contract and item ID: at an address Ethereum and Polygon share, one of the same token
  // ID can be the other network's copy. So the token's own read decides: until it has settled, no resale counts, and then
  // only one on the token's chain (or any, when the read found no token).
  // Settled is this read's own answer: a cached empty one while the read is out again doesn't count.
  const tokenSettledEmpty = isTokenRoute && !token && !tokenQ.isLoading && !tokenQ.isFetching && !tokenQ.error;
  // The catalogue item whose sales (resales, classic orders) are read: an item route's own; a token's from its own row once
  // read. A Polygon collections-v2 token ID carries its item, and LAND's sales are listed by that same decoding; an
  // Ethereum collections-v1 token ID doesn't, so without its row's item its sales aren't read under the one it would shift
  // to. With no token row (the read settled empty), the decoded item, whose resales count only on Polygon (below).
  const tokenIsLand = !!token && (token.category === "parcel" || token.category === "estate");
  const saleItemId = isTokenRoute
    ? token
      ? (token.itemId ?? (isPolygon(token.chainId) || tokenIsLand ? pageItemId : null))
      : tokenSettledEmpty
        ? pageItemId
        : null
    : routeItemId;
  const resalesQ = useShopQuery(marketplace && validContract && saleItemId ? ["item-resales", contractAddress, saleItemId] : null, (signal) => fetchItemResales(contractAddress, saleItemId!, shopReads(signal)), { staleMs: 0 });
  const classicQ = useShopQuery(marketplace && validContract && saleItemId ? ["classic-orders", contractAddress, saleItemId] : null, (signal) => fetchClassicItemOrders(contractAddress, saleItemId!, shopReads(signal)), { staleMs: 0 });
  const tokenResale: UnifiedListing | null =
    isTokenRoute && (token || tokenSettledEmpty) ? ((resalesQ.data ?? []).find((r) => r.tokenId === routeTokenId && (token ? r.chainId === token.chainId : isPolygon(r.chainId))) ?? null) : null;
  // The row that names what the page shows. The card and the item's metadata fill in around it only when they are that
  // asset on its chain: both are passed or read by contract and ID alone.
  const shownRow = token ?? tokenResale ?? listing;
  // The catalogue item the page's details describe (metadata, URN, traits). A token's comes from its own row; only a
  // Polygon (collections-v2) token ID carries its item, and an Ethereum collections-v1 one doesn't, so until a row names
  // it the details stay empty rather than describe the item its ID would shift to.
  const tokenRow = token ?? tokenResale;
  const detailItemId = isTokenRoute ? (tokenRow?.itemId ?? (tokenRow && isPolygon(tokenRow.chainId) ? pageItemId : null)) : routeItemId;
  const metaQ = useShopQuery(validContract && detailItemId ? ["item-meta", contractAddress, detailItemId] : null, (signal) => fetchItemMeta(contractAddress, detailItemId!, shopReads(signal)), { staleMs: 5 * 60_000 });
  const meta = metaQ.data ?? null;
  const shownMeta = meta && (!shownRow || meta.chainId === shownRow.chainId) ? meta : null;

  const current: CatalogItem = useMemo(() => {
    let item: CatalogItem = { ...(!shownRow || (passedItem && passedItem.chainId === shownRow.chainId) ? seed : stubSeed) };
    if (listing) item = { ...item, ...listing, tokenId: undefined, itemId: routeItemId ?? listing.itemId };
    if (token) {
      item = {
        ...item,
        id: token.id,
        name: token.name || item.name,
        contractAddress: token.contractAddress,
        // The placeholder's item is the token ID's decoding, which only a Polygon token carries.
        itemId: token.itemId ?? (isPolygon(token.chainId) ? item.itemId : null),
        tokenId: token.tokenId,
        issuedId: token.issuedId ?? item.issuedId,
        category: token.category || item.category,
        rarity: token.rarity ?? item.rarity,
        network: token.network,
        chainId: token.chainId,
        thumbnail: token.image || item.thumbnail,
        urn: token.urn ?? item.urn,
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
        name: tokenResale.name || item.name,
        contractAddress: tokenResale.contractAddress,
        itemId: tokenResale.itemId ?? (isPolygon(tokenResale.chainId) ? item.itemId : null),
        tokenId: routeTokenId!,
        issuedId: tokenResale.issuedId ?? item.issuedId,
        category: tokenResale.category || item.category,
        rarity: tokenResale.rarity ?? item.rarity,
        network: tokenResale.network,
        chainId: tokenResale.chainId,
        thumbnail: tokenResale.thumbnail || item.thumbnail,
        urn: tokenResale.urn ?? item.urn,
        seller: tokenResale.seller,
        tradeId: tokenResale.tradeId,
        listingType: "secondary",
        manaWei: tokenResale.manaWei,
        priceCredits: 0,
        onSale: true,
        available: undefined,
      };
    }
    if (shownMeta) {
      item = {
        ...item,
        name: item.name || shownMeta.name || "",
        thumbnail: item.thumbnail || shownMeta.thumbnail || "",
        isSmart: shownMeta.isSmart || item.isSmart,
        urn: item.urn ?? shownMeta.urn ?? undefined,
        wearableCategory: item.wearableCategory ?? shownMeta.wearableCategory ?? undefined,
        gender: item.gender ?? shownMeta.gender,
        creator: item.creator || shownMeta.creator || "",
        rarity: item.rarity !== "common" ? item.rarity : (shownMeta.rarity ?? item.rarity),
        category: shownMeta.category && item.category === "wearable" && !item.name ? shownMeta.category : item.category,
        // The chain is the shown listing's or token's own; the metadata's only fills in for a page with neither.
        chainId: shownRow ? item.chainId : (shownMeta.chainId ?? item.chainId),
        network: shownRow ? item.network : (shownMeta.network ?? item.network),
        available: isTokenRoute ? undefined : (item.available ?? shownMeta.available ?? undefined),
      };
    }
    if (!item.creator && collectionQ.data?.creator) item = { ...item, creator: collectionQ.data.creator };
    return item;
  }, [seed, stubSeed, passedItem, shownRow, listing, token, tokenResale, shownMeta, collectionQ.data, routeItemId, routeTokenId, isTokenRoute]);

  // What a purchase here buys: the shown listing's or token's own asset (lib/purchaseIdentity). The offer, the cart line,
  // the cart's re-check and the purchase it settles all use it; rows that disagree refuse the sale.
  const purchase = useMemo(
    () => purchaseIdentity({ contractAddress, itemId: isTokenRoute ? null : routeItemId, tokenId: routeTokenId }, { listing, token, tokenResale }),
    [contractAddress, isTokenRoute, routeItemId, routeTokenId, listing, token, tokenResale],
  );
  const asset: AssetId | null = purchase.kind === "ready" ? purchase.asset : null;
  // While no row names the purchase, the reads that would: still out (the panel waits), settled with no row (nothing to
  // sell), or failed (the panel's failed state, whose retry reads them again).
  const identityReads = isTokenRoute ? [tokenQ, ...(marketplace ? [resalesQ] : [])] : [listingQ];
  // A token read out again over a cached empty answer is still reading.
  const identityReading = identityReads.some((q) => q.isLoading) || (isTokenRoute && !token && tokenQ.isFetching);
  const identityFailed = !identityReading && identityReads.some((q) => !!q.error);
  const unidentified = purchase.kind === "pending" && !identityReading && !identityFailed;
  // Meanwhile the panel shows those reads' state whatever the sale flag says (a direct link has no card to say it).
  const awaitingIdentity = purchase.kind === "pending" && (identityReading || identityFailed) && (!isTokenRoute || marketplace);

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
  const forSale = (isTokenRoute ? marketplace && !!current.onSale : isListingForSale(current)) && !unidentified;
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

  const urnForTraits = shownMeta?.urn ?? current.urn ?? (isPolygon(current.chainId) ? itemUrn(current) : null);
  const vrmQ = useShopQuery(urnForTraits && current.category === "wearable" ? ["item-vrm", urnForTraits] : null, () => fetchVrmExportBlocked(urnForTraits!), { staleMs: 30 * 60_000 });
  const videoQ = useShopQuery(current.isSmart && detailItemId ? ["item-video", contractAddress, detailItemId] : null, (signal) => fetchItemVideoUrl(contractAddress, detailItemId!, signal), { staleMs: 30 * 60_000 });
  const permissionsQ = useShopQuery(current.isSmart && urnForTraits ? ["item-permissions", urnForTraits] : null, (signal) => fetchSmartWearableRequiredPermissions(urnForTraits!, signal), { staleMs: 30 * 60_000 });

  // The anchor: the network and catalogue item ID of what the page shows, from the row that names it (lib/railIdentity).
  // Ethereum and Polygon contracts can share an address, so the rail reads and leaves out this network's item only.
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
  const cartInput = cardInput && asset ? { ...cardInput, asset, listing: listingRef } : null;
  // What a purchase dialog opens on, and is held to: the asset and the listing the buyer reviewed. Once the page moves
  // to another asset or listing, an open dialog asks for review again instead of buying (a payment it already sent
  // keeps being tracked).
  const reviewKey = purchaseReviewKey(asset, { ...listingRef, manaWei: current.manaWei ?? null, orderPrice: legacyOrder?.price ?? null });
  // Buy now's line as the page has it now, with the offer the buyer sees.
  const liveBuyLine = cartInput ? { ...cartInput, seen: offer ?? null } : null;
  const cartLine = cartInput ? cartLines.find((l) => sameAsset(l.asset, cartInput.asset) && (l.listing.tradeId ?? "") === (cartInput.listing.tradeId ?? "")) : undefined;
  const stockCap = isTokenRoute ? 1 : typeof current.available === "number" ? current.available : Infinity;
  const atStockCap = !!cartLine && cartLine.quantity >= stockCap;

  const saleActive = useSaleActive({ priceCredits: current.priceCredits, compareAtCredits: current.compareAtCredits, saleEndsAt: current.saleEndsAt });
  const [rarityAnchor, setRarityAnchor] = useState<HTMLElement | null>(null);
  const [availabilityAnchor, setAvailabilityAnchor] = useState<HTMLSpanElement | null>(null);
  const [resaleListOpen, setResaleListOpen] = useState(false);
  // Each purchase dialog keeps what it opened on (`reviewed`, the page's `reviewKey` then): see `reviewKey`.
  const [buyingOrder, setBuyingOrder] = useState<{ order: LegacyOrderRef; quoted: ManaWei | null; reviewed: string | null } | null>(null);
  // An order that went out (confirmed, or still confirming) has the page read again once its dialog closes, or the page
  // unmounts, not while it shows: the read drops the token until it answers, and would take the dialog with it.
  const { arm: readOrderAgainOnClose, fire: readIfOrdered } = useReadOnClose(invalidateShopQueries);
  const closeOrderBuy = () => {
    setBuyingOrder(null);
    readIfOrdered();
  };
  const [buyingMixed, setBuyingMixed] = useState<{ line: CartAddInput; offer: PurchaseOffer; mixed: MixedPayment; reviewed: string | null } | null>(null);
  // Buy now's dialog (upstream's BuyModal); `resume` when the page is back from the credits top-up it started. The query
  // alone opens nothing: only this tab's record of the purchase this account confirmed does (credits/returns.ts).
  // Its line and offer are kept from when it opened (`line`), or, back from a top-up, from when the page first has them.
  // Back from a top-up it opens on the line the buyer confirmed before leaving (`reviewedLineId`), kept after the resume
  // itself is used.
  const [buyNow, setBuyNow] = useState<{ resume: Pick<BuyNowReturn, "account" | "lineId" | "credits"> | null; line?: CartAddInput; reviewed?: string | null; reviewedLineId?: string } | null>(null);
  useEffect(() => {
    const search = new URLSearchParams(location.search);
    if (search.get("buy") !== "resume" || session.kind === "signedOut" || !account) return;
    search.delete("buy");
    const rest = search.toString();
    navigate({ pathname: location.pathname, search: rest ? `?${rest}` : "" }, { replace: true, state: location.state });
    // The credits page names the order it credited: only that order's top-up may finish the purchase.
    const order = (location.state as { topUpOrder?: unknown } | null)?.topUpOrder;
    const handoff = takeBuyNowReturn(location.pathname, account, typeof order === "string" ? order : null);
    if (handoff) setBuyNow({ resume: { account: handoff.account, lineId: handoff.lineId, credits: handoff.credits }, reviewedLineId: handoff.lineId });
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

  // The identifying read's failure comes first until it succeeds: metadata that answered (even empty) can't establish the
  // item is gone while the listing couldn't be read.
  const identityError = isTokenRoute ? tokenQ.error : (listingQ.error ?? null);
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
  const description = shownMeta?.description ?? "";
  const utility = shownMeta?.utility ?? null;
  const network = current.chainId === 1 || current.chainId === 11_155_111 ? "ethereum" : "polygon";
  const resales = (resalesQ.data ?? []).filter((r) => r.tokenId !== routeTokenId || !isTokenRoute);
  const params2 = { contractAddress, tokenId: routeTokenId ?? "" };

  const orderQuote = offer ? offerQuote(offer, "mana") : null;
  const onBuy = (method: PaymentMethod, _offer?: unknown, mixed?: MixedPayment) => {
    if (!cartInput) return;
    if (mixed && method === "mana" && offer) {
      setBuyingMixed({ line: cartInput, offer, mixed, reviewed: reviewKey });
      return;
    }
    if (legacyOrder && method === "mana" && offer && offerSettlementKey(offer, "mana")?.call.kind === "one") {
      setBuyingOrder({ order: legacyOrder, quoted: orderQuote?.method === "mana" ? orderQuote.amount : null, reviewed: reviewKey });
      return;
    }
    launch({ line: cartInput, method, offer }, (to) => navigate(to));
  };
  const onAddToCart = (method: PaymentMethod | null) => {
    if (!cartInput) return;
    launch({ line: cartInput, method, offer, intent: "add" }, (to) => navigate(to));
  };

  // The item a favorite names: the page's own item (a token's from its row, never an Ethereum v1 ID's decoding).
  const favItemId = detailItemId && current.name && !["parcel", "estate"].includes(current.category) ? detailItemId : null;
  const hasResales = resales.length > 0 || (classicQ.data?.length ?? 0) > 0;
  const isLand = current.category === "parcel" || current.category === "estate";
  const canBuyResale = marketplace && !!pageItemId && !isLand;
  const showResales = canBuyResale && ((hasResales && !isTokenRoute) || resaleListOpen);
  const bidHref = isTokenRoute ? shopPath("tokenBid", params2) : shopPath("itemBid", { contractAddress, itemId: pageItemId ?? "" });
  const stock = supply !== null && maxSupply ? { supply, max: maxSupply } : null;
  const siblings = collectionItemsQ.data?.items ?? [];
  const sibling = detailItemId ? siblings.find((s) => s.itemId === detailItemId && s.chainId === current.chainId) : undefined;
  const traitRows = [current, shownMeta, sibling].filter(Boolean) as Array<Pick<CatalogItem, "emoteLoop" | "emoteHasSound" | "emoteHasProps">>;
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
              ) : awaitingIdentity || (forSale && !outOfStock) ? (
                purchase.kind === "conflict" ? (
                  <div className="shop-pay__block shop-pdp__nfs">
                    <p role="status" data-testid="purchase-refused">
                      {PURCHASE_REFUSED}
                    </p>
                  </div>
                ) : (
                <PaymentPanel
                  offer={offer}
                  status={purchase.kind === "pending" ? (identityFailed ? "failed" : "loading") : offers.status}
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
                  canAdd={!!cartInput}
                  stock={stock}
                  setupUrl={services.walletSetupUrl}
                  revalidation={offersRevalidation(offers.status, offers.retry)}
                  onRetry={purchase.kind === "pending" ? () => identityReads.forEach((q) => q.refetch()) : offers.retry}
                  onBuy={onBuy}
                  onAddToCart={onAddToCart}
                  onBuyNow={inPlace && liveBuyLine ? () => setBuyNow({ resume: null, line: liveBuyLine, reviewed: reviewKey }) : undefined}
                />
                )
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
          {buyNow && (buyNow.line || (inPlace && liveBuyLine)) ? (
            <BuyModal
              line={buyNow.line ?? liveBuyLine!}
              returnPath={itemHref}
              resume={buyNow.resume}
              onResumeUsed={() => setBuyNow((b) => (b ? { ...b, resume: null } : b))}
              onClose={() => setBuyNow(null)}
              changed={
                buyNow.line
                  ? buyNow.reviewed !== reviewKey
                  : !!buyNow.reviewedLineId && (!liveBuyLine || cartLineId(liveBuyLine.asset, liveBuyLine.listing) !== buyNow.reviewedLineId)
              }
            />
          ) : null}
          {buyingMixed ? (
            <CombinedBuy
              line={buyingMixed.line}
              offer={buyingMixed.offer}
              mixed={buyingMixed.mixed}
              changed={buyingMixed.reviewed !== reviewKey}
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
              changed={buyingOrder.reviewed !== reviewKey}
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
