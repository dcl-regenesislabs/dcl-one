// from: shop@2d3bf62:app/src/components/AssetCard/AssetCard.tsx, app/src/components/AssetCard/AssetCard.styles.ts
//       (the favorites grid's card: artwork on the rarity wash, name, "By {creator}", price, rarity and category chips, heart)

import type { ReactNode } from "react";
import { ShopRouteLink } from "../../components/ShopRouteLink";

import { rarityDescription, rarityLabel } from "@shop/discovery/lib/rarity";
import { ShopCard, ShopCardFavorite, ShopThumbnailImage, useThumbnailPublicBase, ShopGlyph as Icon } from "@dcl/one-ui";
import { publicThumbnail, publicThumbnailSet } from "@web-core/thumbnail";
import { CreditsAmount } from "@ui/shop/discovery/components/PriceTag";
import { useCreatorName } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { t } from "@shop/discovery/intl";
import { categoryIcon } from "@ui/shop/discovery/lib/itemIcons";
import { shopPath } from "@shop/route-pages";
import type { FavoriteItem } from "@shop/market/lib/catalog";
import "@ui/shop/discovery/components/assetcard.css";
import "@ui/shop/discovery/components/pricetag.css";
import "../pages/shopfavorites.css";

function itemPrice(item: Pick<FavoriteItem, "isOnSale" | "priceCredits">) {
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
        linkComponent={ShopRouteLink}
        rarity={item.rarity}
        rarityLabel={rarityLabel(item.rarity)}
        rarityDescription={rarityDescription(item.rarity)}
        subtitle={author ? t("search.byCreator", { name: author }) : undefined}
        categoryIcon={catIco ? <Icon name={catIco} size={15} /> : undefined}
        price={<span data-testid="shop-item-price">{itemPrice(item)}</span>}
        favorite={
          onToggleSave ? (
            <ShopCardFavorite saved={!!saved} label={saved ? `Remove ${item.name} from favorites` : `Save ${item.name}`} onClick={onToggleSave} />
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
