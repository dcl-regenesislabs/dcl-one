// from: shop@94584a5c:app/src/components/AssetCard (the owned-token card of My Assets);
//       catalyrst-v2 ui3/src/marketplace/components/AssetPreviewTile.tsx (the tile markup)
// One owned token in a grid: thumbnail, name, rarity, and its open listing. A token's listing is a
// resale, so the price shown is the MANA the order signed (or "USD-pegged, paid in MANA"), never credits.

import type { ReactNode } from "react";
import { ShopRouteLink } from "@/features/shop/components/ShopRouteLink";

import { ShopCard, ShopCardPrice } from "@dcl/one-ui";
import { shopPath } from "@shop/route-pages";
import type { MyAsset } from "@shop/market/lib/api";
import { ManaAmount, manaNetworkOf } from "./kit";

export function listingLabel(asset: Pick<MyAsset, "listing" | "chainId">): ReactNode {
  const price = asset.listing?.price;
  if (!price) return "On sale";
  if (price.kind === "mana") return <ManaAmount wei={price.wei} network={manaNetworkOf(asset.chainId)} />;
  const cents = price.usdWei / 10n ** 16n;
  return (
    <span className="mk-usd" title="Paid in MANA at the rate when it sells">
      ${(Number(cents) / 100).toFixed(2)} in MANA
    </span>
  );
}

export default function AssetTile({ asset, actions }: { asset: MyAsset; actions?: ReactNode }) {
  const href = shopPath("tokenDetail", { contractAddress: asset.contractAddress, tokenId: asset.tokenId });
  return (
    <ShopCard
      variant="catalogue"
      data-testid="shop-asset-tile"
      name={asset.issuedId ? `${asset.name} #${asset.issuedId}` : asset.name}
      aria-label={asset.name}
      href={href}
      linkComponent={ShopRouteLink}
      image={asset.image ?? undefined}
      placeholder={asset.name.slice(0, 1)}
      rarity={asset.rarity ?? asset.category}
      price={asset.isOnSale ? (
        <span data-testid="shop-asset-price">{listingLabel(asset)}</span>
      ) : (
        <ShopCardPrice kind="none" label={asset.openRentalId ? "Listed for rent" : "Not for sale"} />
      )}
      footer={actions ? <div className="mk-tile__actions">{actions}</div> : undefined}
    />
  );
}
