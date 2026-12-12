// from: shop@2d3bf62:app/src/pages/ItemDetail.tsx, app/src/pages/ItemDetail.styles.ts;
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/contracts/:contractAddress/items/:itemId`,
//       `/contracts/:contractAddress/tokens/:tokenId`), webapp/src/modules/{item,nft}/actions.ts (FETCH_ITEM_REQUEST, FETCH_NFT_REQUEST),
//       webapp/src/modules/asset/actions.ts (FETCH_SMART_WEARABLE_REQUIRED_PERMISSIONS_REQUEST, FETCH_SMART_WEARABLE_VIDEO_HASH_REQUEST);
//       v2 ui3/src/marketplace/pages/MkAssetDetailView.tsx, MkAssetPage.tsx (superseded)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { Suspense, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Link, useHref, useLinkClickHandler, useLocation, useNavigate, useParams } from "react-router";

import { Button, EmptyState, GeneralEdit, GeneralHideUi, GeneralTransfer, ItemThumb, RarityTag, ShopBadgeSkeleton, ShopSale, Tag, TextArrow, Tooltip, ShopIndexNotice as IndexNotice, useShopQuery, ShopGlyph as Icon, type RarityTagRarity } from "@dcl/one-ui";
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
import { cartInputFor } from "../discovery/components/AssetCard";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import { DetailCollection, DetailCreator } from "./components/DetailBadges";

import Rail from "../discovery/components/Rail";
import SuggestedForYouRow, { RAIL_SIZE as SUGGESTED_RAIL_SIZE, useSuggestedForYou } from "../discovery/components/SuggestedForYouRow";
import { suggestedHiddenReason } from "@shop/discovery/lib/suggestionEvents";
import { indexUnavailable } from "@shop/discovery/freshness";
import { useSaleActive } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { useSeo } from "../discovery/catalogue-document";
import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import type { IconName } from "@shop/discovery/lib/iconName";
import { categoryHref, genderHref, rarityHref, smartHref } from "@shop/discovery/lib/chip-links";
import { genderIcon, slotIcon } from "../discovery/lib/itemIcons";
import { listingKey } from "@shop/discovery/lib/listingKey";
import { ManaAmount } from "../discovery/components/PriceTag";
import { detailRouteFor } from "@shop/discovery/lib/routes";
import { isListingForSale } from "@shop/discovery/lib/pricing";
import { MAX_SUPPLY, rarityDescription, rarityLabel } from "@shop/discovery/lib/rarity";
import { recordViewed } from "../discovery/lib/recently-viewed";
import { itemRoute, routeSegment, tokenRoute } from "@shop/discovery/lib/routes";
import { offerStockShown, saleUnitsHint } from "@shop/discovery/lib/sale";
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
import ItemPreview from "./components/ItemPreview";
import NotifyMe from "./components/NotifyMe";
import { pdpText } from "@shop/detail/lib/copy";
import PaymentPanel from "./components/PaymentPanel";
import ItemActivity, { type ActivityTab } from "./components/ItemActivity";
import { LatestSales } from "./components/TradeHistory";
import { itemIdFromTokenId } from "@shop/detail/lib/token-id";
import { railIdentity } from "./lib/railIdentity";
import { DialogBoundary, preloadable } from "./lib/preloadable";
import { itemUrn } from "@shop/detail/lib/urn";
import { fetchItemHides, fetchVrmExportBlocked } from "./lib/wearable-rules";
import { purchaseIdentity, purchaseReviewKey } from "./lib/purchaseIdentity";
import { offerQueryKey, offersRevalidation, useOffers, type OfferQuery } from "./offers";
import { EnsureQueryClient, useShopServices } from "../checkout/services";
import { manaRelayed, shownManaBalance, useManaBalance } from "../credits/hooks";
import { decodeCardPurchases } from "@shop/credits/credits";
import { useBuysInPlace, usePurchaseLauncher } from "./purchase";
import { takeBuyNowReturn, type BuyNowReturn } from "../credits/returns";
import { isResale, listingTypeFor, relayedTransfer } from "@shop/market/access-rule";
import { landCategoryOf } from "@shop/land/contracts";
import { serviceBase } from "@web-core/catalyst/client";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { shopReads } from "@/data/lib/shop/reads";
import LandTokenSkeleton from "./components/LandTokenSkeleton";
import "./itemdetail.css";

// The purchase dialogs and the LAND page carry the checkout and LAND code: a visitor needs them only after a buy click
// or on a LAND token, so they load on demand and the item page hydrates without them.
const BuyModal = preloadable(() => import("./components/BuyModal"));
const CombinedBuy = preloadable(() => import("./components/CombinedBuy"));
const LegacyOrderBuy = preloadable(() => import("./components/LegacyOrderBuy"));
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

const TAG_RARITIES = new Set<string>(["base", "common", "uncommon", "rare", "epic", "legendary", "exotic", "mythic", "unique"]);

/** Room left above the resale list when a button scrolls to it: the holiday band's height and a gap. */
const RESALES_SCROLL_GAP = 48;

/** A design-system Button that navigates through the router, as the owner's actions do. */
function LinkButton({ to, variant, icon, testId, children }: { to: string; variant: "secondary" | "dark" | "text"; icon?: ReactNode; testId: string; children: string }) {
  const href = useHref(to);
  const onClick = useLinkClickHandler<HTMLAnchorElement>(to);
  return (
    <Button variant={variant} size="lg" className="shop-detail__manage-action" href={href} onClick={onClick} startIcon={icon} data-testid={testId}>
      {children}
    </Button>
  );
}

/** The rarity the tags and thumbnails have colours for, or undefined for any other. */
function knownRarity(rarity: string | null | undefined): RarityTagRarity | undefined {
  const key = rarity?.toLowerCase();
  return key && TAG_RARITIES.has(key) ? (key as RarityTagRarity) : undefined;
}

/** The rarity tag's colour: the item's rarity, or Common's for one the design has no colour for. */
function tagRarity(rarity: string): RarityTagRarity {
  return knownRarity(rarity) ?? "common";
}

/** Figma's item-category-tag: the item's category, gender or trait with its icon, 26px (24 on one column). */
function ItemTag({ icon, testId, children }: { icon: IconName | null; testId?: string; children: ReactNode }) {
  return (
    <Tag variant="item" viewport="responsive" icon={icon ? <Icon name={icon} size={16} /> : undefined} data-testid={testId}>
      {children}
    </Tag>
  );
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
  // Resales, bids, owner actions, LAND, owners and sales are the Marketplace (market/access.tsx), by audience
  // (access-rule.ts): spending Polygon MANA (resales, offers) is "mana", what anyone may see (owners, sales, LAND) is
  // "everyone", and selling or anything on Ethereum is "web3". Off, the page is the old shop's: the item and its sale.
  const marketplaceAccess = useMarketplaceAccess("mana");
  const marketplace = marketplaceAccess === "on";
  const publicAccess = useMarketplaceAccess("everyone");
  const marketplacePublic = publicAccess === "on";
  const marketplaceWeb3 = useMarketplaceAccess("web3") === "on";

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
  // An Ethereum resale stays on sale for whoever sees resales: an email account that can't pay it there is shown the
  // price, and Buy says what it takes (PaymentPanel's buy guide).
  const forSale = (isTokenRoute ? marketplace && !!current.onSale : isListingForSale(current) && (!isResale(current) || marketplace)) && !unidentified;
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
  // A web2 account's too: one that holds MANA is offered it (offersMana).
  const manaQ = useManaBalance(session.kind !== "signedOut" ? account : null, manaChain);
  // What decides whether MANA is shown, as in the checkout (with the relay off a web2 account is shown none).
  const manaBalance = shownManaBalance(session, manaQ.data, manaRelayed(services.gasless));

  const urnForTraits = shownMeta?.urn ?? current.urn ?? (isPolygon(current.chainId) ? itemUrn(current) : null);
  const vrmQ = useShopQuery(urnForTraits && current.category === "wearable" ? ["item-vrm", urnForTraits] : null, () => fetchVrmExportBlocked(urnForTraits!), { staleMs: 30 * 60_000 });
  // The same entity the VRM flag reads, so the slots it hides cost no request of their own.
  const hidesQ = useShopQuery(urnForTraits && current.category === "wearable" ? ["item-hides", urnForTraits] : null, () => fetchItemHides(urnForTraits!), { staleMs: 30 * 60_000 });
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

  // Figma pdp-buy-section, type=not-on-sale: three of the related items that are on sale, and the rail's View all.
  const similar = useMemo(
    () =>
      rail.items
        .filter((item) => item.priceCredits > 0 && item.available !== 0)
        .flatMap((item) => {
          const to = detailRouteFor(item);
          return to ? [{ item, to }] : [];
        })
        .slice(0, 3),
    [rail.items],
  );
  // Figma pdp-buy-section, type=secondary: with no creator's sale left (the item page's listing prefers one), its offer is
  // the cheapest resale, MANA only; it reaches a session the Marketplace serves (its switch on, a web3 session).
  const openResales = () => {
    setActivityTab("listings");
    requestAnimationFrame(() => {
      const list = document.getElementById("shop-resales");
      if (!list) return;
      // Land the list under the Shop's pinned bars (the site's nav and the Shop's tools row) and the holiday band that hangs
      // from them, not behind them as a plain scrollIntoView would.
      const pinned = document.querySelector(".cs__tools")?.getBoundingClientRect().bottom ?? 0;
      // A visitor who asks for reduced motion lands on it at once.
      const reduced = typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      window.scrollTo({ top: list.getBoundingClientRect().top + window.scrollY - pinned - RESALES_SCROLL_GAP, behavior: reduced ? "auto" : "smooth" });
    });
  };
  const resaleOffer = !isTokenRoute && isResale(current) ? { soldOut: shownMeta?.available === 0, onViewAll: openResales } : null;
  // The rail shows items on sale, so its View all opens the same list filtered to what's on sale.
  const similarAllBase = rail.isCollectionOnly ? `${SHOP_BASE}/collection/${contractAddress}` : categoryHref(current);
  const similarAllTo = similarAllBase ? `${similarAllBase}${similarAllBase.includes("?") ? "&" : "?"}status=on_sale` : undefined;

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
  // The activity's tab (Figma pdp-activity): Listings unless the visitor picks another; the page's resale links open it.
  const [activityTab, setActivityTab] = useState<ActivityTab>("listings");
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
  const catIco = slotIcon(current);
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
  // A resale is a reseller's copy, not the creator's stock: the creator selling out (Figma type=secondary's "Sold out")
  // leaves the resale on sale.
  const outOfStock = !isTokenRoute && supply === 0 && !isResale(current);
  // Figma pdp-buy-section, type=offer: the sale is drawn in the buy section's price row (PaymentPanel), the coupon's
  // scale only when the coupon runs out before the stock.
  const sale = showCompareAt
    ? {
        was: current.compareAtCredits!,
        until: current.saleEndsAt,
        offerStock: offerStockShown(current.coupon?.checks?.uses ? { used: current.coupon.used, uses: Number(current.coupon.checks.uses) } : null, supply),
        unitsLeft: saleUnitsHint(current.saleUnitsLeft),
      }
    : null;
  const owns = isTokenRoute && !!ownedQ.data;
  // The owner's own listing price (Figma owner-remove), read from the listing whatever the owner may pay with.
  const ownListingMana = owns && ownedQ.data?.isOnSale ? parseManaWei(current.manaWei ?? null) : null;
  // An owner transfers on Polygon through the relay whatever the account, on Ethereum only from a web3 wallet; selling,
  // editing and taking a listing down stay web3 until a web2 seller is told the sale pays MANA, not Credits.
  const canTransfer = marketplaceWeb3 || (marketplacePublic && relayedTransfer({ chainId: current.chainId, category: current.category }));
  const ownerActions = ownedQ.data?.isOnSale ? marketplacePublic : canTransfer;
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
  // The activity reads the item its listings are read under (saleItemId): on a token page that is the token row's item,
  // never the token ID's collections-v2 decoding, which names another item for an Ethereum collections-v1 token. A token
  // page whose item can't be named (no item on its row, or a token read that failed) has no item activity to read.
  const activityItemId = saleItemId;
  // The activity is anyone's (its Owners tab); its Listings and Offers only for who can trade (`marketplace`).
  const showActivity = marketplacePublic && validContract && !isLand && !!activityItemId;
  // Listings has answered once both of its reads have. A retry re-reads only what failed: the buy panel reads the
  // resales too.
  const listingsRead = {
    loaded: !!resalesQ.data && !!classicQ.data,
    failed:
      resalesQ.error || classicQ.error
        ? {
            onRetry: () => {
              if (resalesQ.error) resalesQ.refetch();
              if (classicQ.error) classicQ.refetch();
            },
          }
        : null,
  };
  // "Buy resale" under "Not for Sale" leads to the resellers' list, so it shows only while that list has a copy to buy.
  const offersResale = canBuyResale && hasResales;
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

  return (
    <div className="shop-page shop-detail shop-pdp" data-route={isTokenRoute ? "token" : "item"}>
      <nav className="shop-pdp__crumbs" aria-label={t("itemDetail.breadcrumbAria")}>
        <Link to={`${SHOP_BASE}/items`}>{t("nav.collectibles")}</Link>
        <span aria-hidden>/</span>
        <span aria-current="page">{current.name || t("itemDetail.itemFallback")}</span>
      </nav>

      <div className="shop-detail__main">
        <div className="shop-detail__preview" data-testid="item-preview">
          {current.name ? <ItemPreview item={current} /> : <div aria-busy="true" aria-label={t("itemDetail.previewLoading")} />}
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
              {/* Figma pdp-info: the name and its tags, then the description, the utility and the creator, each a section. */}
              <div className="shop-pdp__about">
                <div className="shop-pdp__intro">
                  <div className="shop-pdp__name">
                    <div className="shop-pdp__head">
                      <h1 className="shop-pdp__title">
                        {current.name}
                        {isTokenRoute && current.issuedId ? ` #${current.issuedId}` : ""}
                      </h1>
                      {favItemId ? <FavoriteButton contractAddress={contractAddress} itemId={favItemId} name={current.name} /> : null}
                    </div>
                  </div>
                  <div className="shop-detail__chips" data-testid="detail-tags">
                    <Tooltip anchor={rarityAnchor} label={rarityTip(rarity)} side="top" keepInViewport maxWidth={240} arrow tipClassName="shop-pdp__tip">
                      {rarityHref(rarity) ? (
                        <Link ref={setRarityAnchor} className="shop-pdp__tag" to={rarityHref(rarity)!} data-testid="detail-rarity-link">
                          <RarityTag rarity={tagRarity(rarity)} label={rarityLabel(rarity)} viewport="responsive" />
                        </Link>
                      ) : (
                        <span ref={setRarityAnchor} className="shop-pdp__tag" tabIndex={0}>
                          <RarityTag rarity={tagRarity(rarity)} label={rarityLabel(rarity)} viewport="responsive" />
                        </span>
                      )}
                    </Tooltip>
                    {categoryHref(current) ? (
                      <Link className="shop-pdp__tag" to={categoryHref(current)!} title={t("filter.browseByCategory", { category: categoryLabel(current) })} data-testid="detail-category-link">
                        <ItemTag icon={catIco}>{categoryLabel(current)}</ItemTag>
                      </Link>
                    ) : (
                      <ItemTag icon={catIco}>{categoryLabel(current)}</ItemTag>
                    )}
                    {gender && genderHref(current) ? (
                      <Link className="shop-pdp__tag" to={genderHref(current)!} title={t("itemDetail.browseBodyShape", { bodyShape: gender })} data-testid="detail-gender-link">
                        <ItemTag icon={genderIco}>{gender}</ItemTag>
                      </Link>
                    ) : gender ? (
                      <ItemTag icon={genderIco}>{gender}</ItemTag>
                    ) : null}
                    {current.isSmart ? (
                      <Link className="shop-pdp__tag" to={smartHref()} title={t("filter.browseBySmart")} data-testid="detail-smart">
                        <ItemTag icon="smart">{t("itemDetail.smart")}</ItemTag>
                      </Link>
                    ) : null}
                    {emoteTraits.emoteLoop != null ? (
                      <ItemTag icon={emoteTraits.emoteLoop ? "play-loop" : "play-once"} testId="detail-play-mode">
                        {emoteTraits.emoteLoop ? t("itemDetail.playLoop") : t("itemDetail.playOnce")}
                      </ItemTag>
                    ) : null}
                    {emoteTraits.emoteHasSound ? (
                      <ItemTag icon="sound" testId="detail-sound">
                        {t("itemDetail.emoteSound")}
                      </ItemTag>
                    ) : null}
                    {emoteTraits.emoteHasProps ? (
                      <ItemTag icon="props" testId="detail-props">
                        {t("itemDetail.emoteProps")}
                      </ItemTag>
                    ) : null}
                    {vrmQ.data ? (
                      <Tag
                        variant="item"
                        viewport="responsive"
                        className="shop-pdp__tag-blocked"
                        icon={<Icon name="ban" size={16} />}
                        tabIndex={0}
                        title={t("itemDetail.exportBlockedTooltip")}
                        aria-label={t("itemDetail.exportBlockedTooltip")}
                        data-testid="detail-export-blocked"
                      >
                        {t("itemDetail.exportBlocked")}
                      </Tag>
                    ) : null}
                    {utility ? (
                      <ItemTag icon="utility" testId="detail-utility-chip">
                        {t("itemDetail.utility")}
                      </ItemTag>
                    ) : null}
                  </div>
                </div>

                {description ? (
                  <section className="shop-pdp__section" data-testid="detail-description">
                    <h2 className="shop-detail__label">{t("itemDetail.description")}</h2>
                    <ClampedDescription key={description} text={description} />
                  </section>
                ) : null}
                {utility ? (
                  <section className="shop-pdp__section" data-testid="detail-utility">
                    <h2 className="shop-detail__label">{t("itemDetail.utility")}</h2>
                    <p className="shop-pdp__text">{utility}</p>
                  </section>
                ) : null}
                {permissionsQ.data?.length ? (
                  <ul className="shop-detail__permissions" data-testid="detail-permissions">
                    {permissionsQ.data.map((p) => (
                      <li key={p}>{p}</li>
                    ))}
                  </ul>
                ) : null}

                {showCreator || collectionQ.data?.name || collectionPending || showOwner ? (
                  <div className="shop-detail__meta" data-testid="detail-meta">
                    {showCreator ? <DetailCreator address={current.creator} /> : null}
                    {collectionQ.data?.name ? (
                      <DetailCollection contractAddress={contractAddress} name={collectionQ.data.name} image={current.thumbnail} rarity={knownRarity(current.rarity)} label={(name) => <>{t("itemDetail.collection")} {name}</>} />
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

                {hidesQ.data?.length ? (
                  <section className="shop-pdp__section" data-testid="detail-hides">
                    <h2 className="shop-detail__label shop-pdp__hides-label">
                      <GeneralHideUi size={20} aria-hidden="true" />
                      {t("itemDetail.hides")}
                    </h2>
                    <ul className="shop-pdp__hides">
                      {hidesQ.data.map((slot) => (
                        <li key={slot}>
                          <ItemTag icon={slotIcon({ category: "wearable", wearableCategory: slot })}>{slot.replace(/_/g, " ")}</ItemTag>
                        </li>
                      ))}
                    </ul>
                  </section>
                ) : null}
              </div>

              <hr className="shop-detail__divider" />

              {owns ? (
                // Figma pdp-buy-section, types owner-sale (not listed: transfer it or resell it) and owner-remove (listed:
                // its price, edit it or take it off sale). Its bids and the token's own page stay as links under them.
                <section className="shop-detail__manage" data-testid="manage-actions" aria-label={t("itemDetail.ownToken")}>
                  {ownerActions ? (
                    ownedQ.data?.isOnSale ? (
                      <>
                        {ownListingMana ? (
                          <div className="shop-pay__row">
                            <div className="shop-pay__pricecol">
                              <span className="shop-pay__caption">{t("itemDetail.price")}</span>
                              <div className="shop-pay__price" data-testid="owner-price">
                                <ManaAmount wei={ownListingMana} network={isPolygon(current.chainId) ? "polygon" : "ethereum"} size="lg" />
                              </div>
                            </div>
                          </div>
                        ) : null}
                        {marketplaceWeb3 ? (
                          <>
                            <LinkButton to={shopPath("tokenSell", params2)} variant="secondary" icon={<GeneralEdit size={24} />} testId="owner-edit-price">
                              {pdpText("itemDetail.editPrice")}
                            </LinkButton>
                            <LinkButton to={shopPath("tokenCancel", params2)} variant="dark" testId="owner-remove">
                              {t("itemDetail.manageCancel")}
                            </LinkButton>
                          </>
                        ) : null}
                      </>
                    ) : (
                      <>
                        {canTransfer ? (
                          <LinkButton to={shopPath("tokenTransfer", params2)} variant="dark" icon={<GeneralTransfer size={24} />} testId="owner-transfer">
                            {t("itemDetail.manageTransfer")}
                          </LinkButton>
                        ) : null}
                        {marketplaceWeb3 ? (
                          <LinkButton to={shopPath("tokenSell", params2)} variant="text" testId="owner-resell">
                            {pdpText("itemDetail.resell")}
                          </LinkButton>
                        ) : null}
                      </>
                    )
                  ) : (
                    <p>{t("itemDetail.ownToken")}</p>
                  )}
                  {marketplaceWeb3 ? (
                    <div className="shop-detail__manage-more">
                      <Link to={shopPath("tokenBids", params2)}>{t("itemDetail.bids")}</Link>
                      <Link to={shopPath("tokenManage", params2)}>{t("itemDetail.manage")}</Link>
                    </div>
                  ) : null}
                </section>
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
                  cardPurchases={creditsQ.data ? decodeCardPurchases(creditsQ.data.cardPurchases) : undefined}
                  manaBalance={manaBalance}
                  inCart={!!cartLine && isTokenRoute}
                  atStockCap={atStockCap}
                  canAdd={!!cartInput}
                  stock={resaleOffer ? null : stock}
                  sale={sale}
                  resale={resaleOffer}
                  setupUrl={services.walletSetupUrl}
                  revalidation={offersRevalidation(offers.status, offers.retry)}
                  onRetry={purchase.kind === "pending" ? () => identityReads.forEach((q) => q.refetch()) : offers.retry}
                  onBuy={onBuy}
                  onAddToCart={onAddToCart}
                  onBuyNow={inPlace && liveBuyLine ? () => setBuyNow({ resume: null, line: liveBuyLine, reviewed: reviewKey }) : undefined}
                />
                )
              ) : (
                // Figma pdp-buy-section, type=not-on-sale: "Not for Sale" and why, the stock (or that it is out), then notify me
                // and the resale, then a few similar items on sale.
                <section className="shop-pdp__nfs" data-testid="detail-not-for-sale" aria-label={t("itemDetail.notForSale")}>
                  <div className="shop-pdp__status">
                    <div className="shop-pay__price" data-variant="none" data-testid="item-price">
                      <span>{t("itemDetail.notForSale")}</span>
                      <Tooltip anchor={availabilityAnchor} label={NOT_FOR_SALE_HINT} side="top" keepInViewport maxWidth={240} arrow tipClassName="shop-pdp__tip">
                        <span ref={setAvailabilityAnchor} className="shop-pay__info" tabIndex={0} role="img" aria-label="Availability information" aria-description={NOT_FOR_SALE_HINT}>
                          <Icon name="info" size={16} />
                        </span>
                      </Tooltip>
                    </div>
                    {outOfStock ? (
                      <span className="shop-pdp__out" data-testid="out-of-stock">
                        {t("itemDetail.outOfStock")}
                      </span>
                    ) : stock ? (
                      <div className="shop-pay__stockcol" data-testid="detail-stock">
                        <span className="shop-pay__caption">{t("itemDetail.stock")}</span>{" "}
                        <span className="shop-pay__stock">
                          {stock.supply.toLocaleString("en-US")}/{stock.max.toLocaleString("en-US")}
                        </span>
                      </div>
                    ) : null}
                  </div>
                  {pageItemId || offersResale ? (
                    <div className="shop-pdp__ctas">
                      {pageItemId ? <NotifyMe contractAddress={contractAddress} itemId={pageItemId} chainId={current.chainId} /> : null}
                      {offersResale ? (
                        <Button
                          variant="text"
                          size="lg"
                          className="shop-pdp__resale"
                          startIcon={<ShopSale size={20} aria-hidden="true" />}
                          data-testid="buy-resale"
                          aria-controls="shop-resales"
                          onClick={openResales}
                        >
                          {pdpText("itemDetail.buyResale")}
                        </Button>
                      ) : null}
                    </div>
                  ) : null}
                  {similar.length > 0 ? (
                    <div className="shop-pdp__similar" data-testid="detail-similar">
                      <div className="shop-pdp__similar-head">
                        <h2 className="shop-pdp__similar-title">{pdpText("itemDetail.similarOnSale")}</h2>
                        {similarAllTo ? <TextArrow as={Link} to={similarAllTo} label={t("overview.viewAll")} size="sm" /> : null}
                      </div>
                      <ul className="shop-pdp__similar-cards">
                        {similar.map(({ item, to }) => {
                          const glyph = slotIcon(item);
                          return (
                            <li key={listingKey(item)}>
                              <Link to={to} state={{ item }} aria-label={item.name}>
                                <ItemThumb image={item.thumbnail} rarity={knownRarity(item.rarity)} categoryIcon={glyph ? <Icon name={glyph} size={16} /> : undefined} className="shop-pdp__similar-thumb" />
                              </Link>
                            </li>
                          );
                        })}
                      </ul>
                    </div>
                  ) : null}
                </section>
              )}

              {!owns && isLand && marketplaceWeb3 ? (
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

      {/* A LAND or Estate registry token is a LAND page from the start: its skeleton, in the LAND page's layout, stands
          in while the Marketplace switch is read and the page's code loads, never the item page's. */}
      {isTokenRoute && (landToken || current.category === "parcel" || current.category === "estate") && publicAccess !== "off" ? (
        marketplacePublic ? (
          <Suspense fallback={<LandTokenSkeleton />}>
            <LandBranch contractAddress={contractAddress} tokenId={routeTokenId!} viewer={account} />
          </Suspense>
        ) : landToken ? (
          <LandTokenSkeleton />
        ) : null
      ) : null}

      {/* Figma pdp-activity: the item's listings, owners and offers, with the Marketplace (LAND has its own). */}
      {showActivity ? (
        <ItemActivity
          contractAddress={contractAddress}
          itemId={activityItemId!}
          tokenId={isTokenRoute ? routeTokenId : null}
          resales={resales}
          classic={classicQ.data ?? []}
          listingsRead={listingsRead}
          network={network}
          viewer={account}
          bidHref={bidHref}
          tab={activityTab}
          onTab={setActivityTab}
          trades={marketplace}
        />
      ) : null}

      {/* A token route waits for its token: until then the category is the placeholder's, and LAND has its
          own sales table. */}
      {marketplacePublic && validContract && !isLand && (isTokenRoute ? routeTokenId && token : pageItemId) ? (
        <LatestSales contractAddress={contractAddress} tokenId={isTokenRoute ? routeTokenId! : undefined} itemId={isTokenRoute ? undefined : pageItemId!} />
      ) : null}

      <SuggestedForYouRow exclude={personalExclude} title={pdpText("itemDetail.becauseYouOwn")} show={PERSONAL_RAIL_SIZE} />
      {personalHidden !== null && rail.items.length > 0 ? (
        <Rail
          title={rail.isCollectionOnly ? t("itemDetail.moreFromCollection") : t("itemDetail.youMightAlsoLike")}
          items={rail.items}
          source="related"
          // Figma shop-carousel's View all: the collection, or for related items the catalogue at the item's category.
          viewAllTo={similarAllTo}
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
