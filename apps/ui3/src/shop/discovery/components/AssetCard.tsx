// from: shop@3a322cf9:app/src/components/AssetCard/AssetCard.tsx, app/src/components/AssetCard/AssetCard.styles.ts,
//       app/src/components/CreatorBadge/CreatorBadge.tsx;
//       shop@2d3bf62:app/src/hooks/useFavoriteCount.ts, app/src/components/CreatorName/CreatorName.tsx

import { useEffect, useState, type CSSProperties, type MouseEvent } from "react";
import { Link } from "react-router";

import { shopCartDrawer } from "@shop/cart/drawer";
import { cartLineId, shopCart, useCart } from "../../cart/store";
import { shopClient } from "../../api/host";
import { fetchCatalogByIds } from "@shop/market/lib/catalog";
import { fetchFavoriteStats } from "../../market/lib/favoriteStats";
import { favoriteKey } from "@shop/market/lib/favorites";
import { shopFavorites, useFavorites } from "../../market/store/favorites";
import { itemAsset, tokenAsset, type AssetId } from "@shop/model/asset";
import { parseEvmAddress, shortAddress } from "@shop/model/address";
import { useShopWallet } from "../../wallet/context";
import { formatMana } from "@shop/model/money";
import { cardPrice, type CardPrice } from "@shop/discovery/cardPrice";
import { useAfterHydration, useCreatorProfile, useSaleActive } from "../hooks";
import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { genderIcon } from "../lib/itemIcons";
import { isListingForSale } from "@shop/discovery/lib/pricing";
import { addressAvatarColor, avatarInitial } from "@web-core/profile/avatarColor";
import { rarityCardPalette, rarityDescription, rarityLabel } from "@shop/discovery/lib/rarity";
import { detailRouteFor } from "@shop/discovery/lib/routes";
import { saleDiscountPct, saleUnitsHint } from "@shop/discovery/lib/sale";
import Icon from "./Icon";
import CategoryFlap from "./CategoryFlap";
import PriceTag, { formatCredits, formatCreditsFull } from "./PriceTag";
import SaleTag from "./SaleTag";
import { useShopQuery } from "../query";
import { useThumbnailPublicBase } from "@dcl/one-ui";
import { publicThumbnail, publicThumbnailSet } from "@web-core/thumbnail";
import { sameOriginContentUrl } from "@web-core/catalyst/profile";
import coin from "./assets/credits-coin.svg?url";
import "./assetcard.css";

export type CardSource = "grid" | "trending" | "deals" | "new_creations" | "suggested" | "related" | "recently_viewed" | "collection" | "creator" | "search";

export type AssetCardProps = {
  item: CatalogItem;
  mode?: "shop" | "view";
  source?: CardSource;
  position?: number;
  creatorName?: string | null;
};

export function assetOf(item: CatalogItem): AssetId | null {
  const contract = parseEvmAddress(item.contractAddress);
  if (!contract) return null;
  try {
    if (item.tokenId) return tokenAsset(item.chainId, contract, item.tokenId);
    if (item.itemId != null) return itemAsset(item.chainId, contract, item.itemId);
  } catch {
    return null;
  }
  return null;
}

export function cartInputFor(item: CatalogItem, source?: string) {
  const asset = assetOf(item);
  if (!asset) return null;
  const listing = { ...(item.tradeId ? { tradeId: item.tradeId } : {}), ...(item.acquisition ? { acquisition: item.acquisition } : {}) };
  return {
    asset,
    listing,
    display: {
      name: item.name,
      thumbnail: item.thumbnail || undefined,
      category: item.category,
      ...(item.wearableCategory ? { wearableCategory: item.wearableCategory } : {}),
      rarity: item.rarity,
      creator: item.creator || undefined,
      urn: item.urn,
      href: detailRouteFor(item) ?? undefined,
      ...(item.priceCredits > 0 ? { priceCredits: item.priceCredits } : {}),
    },
    provenance: source ? { source } : {},
    available: item.tokenId ? 1 : (item.available ?? null),
  };
}

function CardFav({ item }: { item: CatalogItem }) {
  const { account } = useShopWallet();
  const favorites = useFavorites();
  const key = favoriteKey(item);
  const faved = !!key && !!favorites.items[key];
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    shopFavorites.reloadFor(account ?? null);
  }, [account]);
  const stats = useShopQuery(key ? ["favorite-count", key, account?.toLowerCase() ?? null] : null, () => fetchFavoriteStats(key!, account), { staleMs: 5 * 60_000 });
  if (!key) return null;
  const hydrating = favorites.status === "loading";
  const count = stats.data ? (hydrating || faved === stats.data.pickedByUser ? stats.data.count : Math.max(0, stats.data.count + (faved ? 1 : -1))) : undefined;
  const label = `${faved ? "Remove from favorites" : "Add to favorites"}${count !== undefined ? `, ${count} saved` : ""}`;
  const toggle = async (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (busy || hydrating) return;
    setBusy(true);
    try {
      const owner = shopFavorites.getState().account;
      const saved = shopFavorites.getState().items[key] ?? (await fetchCatalogByIds([key], shopClient()))[0];
      if (saved && shopFavorites.getState().account === owner) await shopFavorites.toggle(saved);
    } catch {
    } finally {
      setBusy(false);
    }
  };
  return (
    <button type="button" className="shop-card__fav" data-on={faved || undefined} data-count={count !== undefined ? count : undefined} data-testid="card-fav" aria-pressed={faved} aria-label={label} onClick={(e) => void toggle(e)}>
      <Icon name={faved ? "heart-solid" : "heart"} size={16} />
      {count !== undefined ? <span className="shop-card__favcount" data-testid="card-fav-count">{count.toLocaleString("en-US")}</span> : null}
    </button>
  );
}

// Held blank while the profile loads, so a fresh grid does not flash every creator's address first; a feed that
// carries the profile paints it at once and asks for none (its face after hydration: the same-origin face URL is
// the browser's). Upstream shows the name with no "By"; a screen reader still hears it.
export function CardCreator({ address, name, carried }: { address: string; name?: string | null; carried?: CatalogItem["creatorProfile"] }) {
  const asked = useCreatorProfile(carried ? null : address);
  const hydrated = useAfterHydration();
  const { profile, loading } = carried
    ? { profile: { name: carried.name, picture: hydrated && carried.face ? sameOriginContentUrl(carried.face) : null }, loading: false }
    : asked;
  const [broken, setBroken] = useState(false);
  const face = profile?.picture ?? null;
  useEffect(() => setBroken(false), [face]);
  if (loading && !name) return <span className="shop-card__sub">&nbsp;</span>;
  const own = profile?.name?.trim();
  const shown = name || (own ? own.charAt(0).toUpperCase() + own.slice(1) : shortAddress(address));
  return (
    <span className="shop-creator" data-testid="creator">
      {face && !broken ? (
        <img className="shop-creator__ava" data-avatar data-testid="creator-ava" src={face} alt="" loading="lazy" onError={() => setBroken(true)} />
      ) : (
        <span className="shop-creator__ava" data-avatar data-letter data-testid="creator-ava-letter" style={{ backgroundColor: addressAvatarColor(address) }} aria-hidden>
          {avatarInitial(name || own, address)}
        </span>
      )}
      <span className="shop-creator__name" data-testid="creator-name">
        <span data-testid="creator-display" aria-hidden>{shown}</span>
        <span className="shop-sr">{t("search.byCreator", { name: shown })}</span>
      </span>
    </span>
  );
}

export default function AssetCard({ item, mode = "shop", source = "grid", position, creatorName }: AssetCardProps) {
  const thumbnailBase = useThumbnailPublicBase();
  const { session } = useShopWallet();
  const lines = useCart((s) => s.lines);
  const [thumbFailures, setThumbFailures] = useState(0);
  const thumbSource = item.thumbnail ? (thumbFailures ? item.thumbnail : publicThumbnail(item.thumbnail, 320, thumbnailBase)) : undefined;
  const early = position !== undefined && position < 10;
  // A browse card, in either mode (a creator's unlisted items and the off-catalogue grids are view cards), says
  // NOT FOR SALE for a mint with no copies left, as upstream's AssetCard: to a buyer the two mean the same.
  // The outfit pages, which read cardPrice directly, keep upstream's SOLD OUT.
  const fromFeed = cardPrice(item, session);
  const price: CardPrice = fromFeed.kind === "soldOut" ? { kind: "notForSale" } : fromFeed;
  const onSale = useSaleActive({ priceCredits: item.priceCredits, compareAtCredits: item.compareAtCredits, saleEndsAt: item.saleEndsAt });
  const resale = !!item.tokenId || item.listingType === "secondary";
  // A flash sale is a native listing's (upstream applies it to fixed-price listings only). Resales are priced
  // in MANA today, so cardPrice never gives them a was-price; this keeps the sale badge off the Resale tag
  // should a resale ever be priced in Credits.
  const showSale = onSale && !resale && price.kind === "credits" && price.compareAt != null;
  const detailPath = detailRouteFor(item);
  const input = cartInputFor(item, source);
  const lineId = input ? cartLineId(input.asset, input.listing) : null;
  const line = lineId ? lines.find((l) => l.id === lineId) : undefined;
  const stockCap = item.tokenId ? 1 : typeof item.available === "number" ? item.available : Infinity;
  const cartFull = !!line && line.quantity >= stockCap;
  const buyable = mode === "shop" && !!input && isListingForSale(item) && price.kind !== "notForSale";
  // Nothing to buy, a view card included: as upstream's, VIEW stands where Add to cart would (revealed the same
  // way, with Add to cart's hover) and the compact card shows a dark round arrow for the + button. As upstream's
  // ViewCtaLink and ViewRoundLink, both are links to the detail page above the card's overlay link, hidden from
  // assistive tech and out of the tab order: the overlay link is the one announced navigation.
  const viewPath = buyable ? null : detailPath;
  const genderIco = genderIcon(item.gender);
  const palette = rarityCardPalette(item.rarity);
  const unitsLeft = showSale ? saleUnitsHint(item.saleUnitsLeft) : null;
  const network = item.chainId === 1 || item.chainId === 11155111 ? "ethereum" : "polygon";

  const add = (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    if (!input || cartFull) return;
    const before = line?.quantity ?? 0;
    const after = shopCart.add(input).quantity;
    if (after > before) shopCartDrawer.added();
    else shopCartDrawer.open();
  };

  // Web3 sessions also see MANA (AGENTS.md), on sale cards as on the rest.
  const manaLine =
    price.kind === "credits" && price.mana ? (
      <span className="shop-price__or" data-testid="card-price-mana">
        {t("assetCard.orMana", { amount: formatMana(price.mana, { group: true }) })}
      </span>
    ) : null;
  const priceNode =
    price.kind === "credits" ? (
      showSale && price.compareAt ? (
        <div className="shop-card__price" data-variant="sale">
          <span className="shop-card__pricenow" data-testid="card-price-now" title={formatCreditsFull(price.credits)}>
            <img className="shop-card__coin" src={coin} alt="" aria-hidden />
            <span aria-hidden>{formatCredits(price.credits)}</span>
            <span className="shop-sr">{t("assetCard.credits", { count: price.credits })}</span>
          </span>
          <span className="shop-card__pricewas" data-testid="card-price-was" title={formatCreditsFull(price.compareAt)}>
            <span aria-hidden>{formatCredits(price.compareAt)}</span>
            <span className="shop-sr">{t("assetCard.wasCredits", { count: price.compareAt })}</span>
          </span>
          {manaLine}
        </div>
      ) : (
        <div className="shop-card__price" data-testid="card-price" title={formatCreditsFull(price.credits)}>
          <img className="shop-card__coin" src={coin} alt="" aria-hidden />
          <span aria-hidden>{formatCredits(price.credits)}</span>
          <span className="shop-sr">{t("assetCard.credits", { count: price.credits })}</span>
          {manaLine}
        </div>
      )
    ) : (
      <PriceTag price={price} network={network} compactView />
    );

  // The links preload the detail page's code once the card is in view, so a click does not wait for its
  // chunks one import level at a time.
  return (
    <article className="shop-card" data-testid="card" data-sale={showSale || undefined} data-mode={mode} data-position={position}>
      {detailPath ? (
        <Link className="shop-card__link" to={detailPath} state={{ item }} prefetch="viewport" aria-label={item.name} data-testid="card-link" />
      ) : null}
      <CardFav item={item} />
      <div className="shop-card__media" data-testid="card-media" style={{ background: palette.background, "--tile-stroke": palette.stroke } as CSSProperties}>
        <CategoryFlap item={item} testId="card-flap" />
        {showSale && price.kind === "credits" && price.compareAt ? <SaleTag pct={saleDiscountPct(price.compareAt, price.credits)} testId="card-sale-badge" /> : null}
        {resale ? <span className="shop-card__resale" data-testid="card-resale">{t("assetCard.resale")}</span> : null}
        {item.listingCount && item.listingCount > 1 ? (
          <span className="shop-card__count" data-testid="card-listing-count">
            {t("assetCard.listings", { count: item.listingCount })}
          </span>
        ) : null}
        {thumbSource && thumbFailures < 2 ? (
          <img className="shop-card__img" src={thumbSource} alt="" loading={early ? "eager" : "lazy"} decoding="async"
            fetchPriority={early && source === "grid" && position! < 5 ? "high" : undefined}
            srcSet={thumbFailures ? undefined : publicThumbnailSet(item.thumbnail, [320, 640], thumbnailBase)} sizes="(max-width: 640px) 45vw, 240px"
            onError={() => setThumbFailures(n => (thumbSource === item.thumbnail ? 2 : n + 1))} />
        ) : null}
      </div>
      <div className="shop-card__body" data-row data-sale={showSale || undefined}>
        <div className="shop-card__top">
          <div className="shop-card__desc">
            <div className="shop-card__name" data-testid="card-name" title={item.name}>
              <span>{item.name}</span>
            </div>
            {item.issuedId ? (
              <div className="shop-card__sub" data-issued data-testid="card-issued">
                #{item.issuedId}
              </div>
            ) : item.creator ? (
              <div className="shop-card__creator" data-testid="card-author">
                <CardCreator address={item.creator} name={creatorName} carried={item.creatorProfile} />
              </div>
            ) : (
              <div className="shop-card__sub">&nbsp;</div>
            )}
          </div>
        </div>
        <div className="shop-card__action">
          {/* The cart button, or VIEW on a card with nothing to buy, takes this row's place on hover and keyboard focus. */}
          <div className="shop-card__rest" data-chips={buyable || !!viewPath || undefined}>
            <div className="shop-card__chips">
              <span className="shop-card__chip" data-variant="rarity" data-testid="chip-rarity" style={{ background: palette.labelBg, color: palette.label }} title={rarityDescription(item.rarity)}>
                {rarityLabel(item.rarity)}
              </span>
              {item.isSmart ? (
                <span className="shop-card__chip" data-variant="smart" data-testid="chip-smart">
                  <Icon name="smart" size={13} />
                  {t("assetCard.smart")}
                </span>
              ) : null}
              {genderIco ? (
                <span className="shop-card__chip" data-variant="icon">
                  <Icon name={genderIco} />
                </span>
              ) : null}
              {item.emoteLoop !== undefined ? (
                <span className="shop-card__chip" data-variant="icon" data-testid="chip-play-mode" title={item.emoteLoop ? t("itemDetail.playLoop") : t("itemDetail.playOnce")}>
                  <Icon name={item.emoteLoop ? "play-loop" : "play-once"} />
                </span>
              ) : null}
            </div>
            {priceNode}
          </div>
          {buyable ? (
            <>
              <button
                type="button"
                className="shop-card__addround"
                data-testid="card-add-round"
                data-in={cartFull || undefined}
                onClick={add}
                disabled={cartFull}
                aria-label={cartFull ? `${t("itemDetail.inCart")}: ${item.name}` : `${t("itemDetail.addToCart")}: ${item.name}`}
              >
                <Icon name="plus" size={18} />
              </button>
              <button
                type="button"
                className="shop-card__cart"
                data-testid="card-cart"
                data-in={cartFull || undefined}
                onClick={add}
                disabled={cartFull}
                aria-label={cartFull ? `${t("itemDetail.inCart")}: ${item.name}` : `${t("itemDetail.addToCart")}: ${item.name}`}
              >
                <Icon name="cart" />
                <span>{cartFull ? t("itemDetail.inCart") : t("itemDetail.addToCart")}</span>
              </button>
            </>
          ) : viewPath ? (
            <>
              <Link className="shop-card__addround" data-variant="view" data-testid="card-view-round" to={viewPath} state={{ item }} prefetch="viewport" aria-hidden tabIndex={-1}>
                <Icon name="arrow-right" size={18} />
              </Link>
              <Link className="shop-card__cart" data-variant="view" data-testid="card-view" to={viewPath} state={{ item }} prefetch="viewport" aria-hidden tabIndex={-1}>
                <Icon name="eye" size={20} />
                <span>{t("assetCard.view")}</span>
              </Link>
            </>
          ) : null}
        </div>
        {unitsLeft != null ? <p className="shop-card__units">{t("assetCard.unitsLeftAtThisPrice", { count: unitsLeft })}</p> : null}
      </div>
    </article>
  );
}
