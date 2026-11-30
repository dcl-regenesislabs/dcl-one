// from: shop@2d3bf62:app/src/components/AssetCard/AssetCard.tsx, app/src/components/AssetCard/AssetCard.styles.ts
//       (the favorites grid's card: artwork on the rarity wash, name, "By {creator}", price, rarity and category chips, heart)

import type { ReactNode } from "react";
import { CardLink } from "@ui/shop/discovery/components/CardLink";

import { Coin } from "@ui/atoms/icons";
import { rarityDescription } from "@shop/discovery/lib/rarity";
import { ShopCard, ShopThumbnailImage, useThumbnailPublicBase } from "@dcl/one-ui";
import { publicThumbnail, publicThumbnailSet } from "@web-core/thumbnail";
import Icon from "@ui/shop/discovery/components/Icon";
import { CreditsAmount } from "@ui/shop/discovery/components/PriceTag";
import { useCreatorName } from "@ui/shop/discovery/hooks";
import { t } from "@shop/discovery/intl";
import { categoryIcon } from "@ui/shop/discovery/lib/itemIcons";
import { shopPath } from "@shop/route-pages";
import type { FavoriteItem } from "@shop/market/lib/catalog";
import "@ui/shop/discovery/components/assetcard.css";
import "@ui/shop/discovery/components/pricetag.css";
import "../pages/shopfavorites.css";

export function CreditsPrice({ credits }: { credits: number }) {
  return (
    <span className="mk-mana">
      <Coin size={14} />
      <span>{credits.toLocaleString("en-US")}</span>
      <span className="u-sr-only">{credits === 1 ? " credit" : " credits"}</span>
    </span>
  );
}

export function itemPrice(item: Pick<FavoriteItem, "isOnSale" | "priceCredits">) {
  if (!item.isOnSale)
    return (
      <span className="shop-price" data-kind="not-for-sale">
        {t("assetCard.notForSale")}
      </span>
    );
  if (item.priceCredits === null)
    return (
      <span className="shop-price" data-kind="credits-unavailable" data-testid="shop-credits-unavailable">
        <Icon name="warning-fill" size={14} />
        <span>Credits price unavailable</span>
      </span>
    );
  return (
    <span className="shop-price" data-kind="credits">
      <CreditsAmount credits={item.priceCredits} />
    </span>
  );
}

export default function ItemCard({
  item,
  saved,
  onToggleSave,
  actions,
}: {
  item: FavoriteItem;
  saved?: boolean;
  onToggleSave?: () => void;
  actions?: ReactNode;
}) {
  const thumbnailBase = useThumbnailPublicBase();
  const href = shopPath("itemDetail", { contractAddress: item.contractAddress, itemId: item.itemId });
  const author = useCreatorName(item.creator);
  const catIco = categoryIcon({ category: item.category });
  return (
    <div className="shop-favcard">
      <ShopCard
        variant="catalogue"
        name={item.name}
        aria-label={item.name}
        data-testid="shop-item-card"
        href={href}
        linkComponent={CardLink}
        rarity={item.rarity}
        rarityDescription={rarityDescription(item.rarity)}
        subtitle={author ? t("search.byCreator", { name: author }) : undefined}
        categoryIcon={catIco ? <Icon name={catIco} size={15} /> : undefined}
        price={<span data-testid="shop-item-price">{itemPrice(item)}</span>}
        favorite={
          onToggleSave ? (
            <button
              type="button"
              className="shop-card__fav"
              data-on={saved || undefined}
              aria-pressed={!!saved}
              aria-label={saved ? `Remove ${item.name} from favorites` : `Save ${item.name}`}
              onClick={onToggleSave}
            >
              <Icon name={saved ? "heart-solid" : "heart"} size={16} />
            </button>
          ) : null
        }
        artwork={
          item.thumbnail ? (
            <ShopThumbnailImage
              className="shop-card__img"
              src={publicThumbnail(item.thumbnail, 320, thumbnailBase)}
              srcSet={publicThumbnailSet(item.thumbnail, [320, 640], thumbnailBase)}
              sizes="(max-width: 640px) 45vw, 240px"
              fallbackSrc={item.thumbnail}
              alt=""
              loading="lazy"
              decoding="async"
            />
          ) : null
        }
      />
      {actions ? <div className="shop-favcard__actions">{actions}</div> : null}
    </div>
  );
}
