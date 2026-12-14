// from: shop@94584a5c:app/src/components/AssetCard (the owned-token card of My Assets);
//       catalyrst-v2 ui3/src/marketplace/components/AssetPreviewTile.tsx (the tile markup)
// One owned token in a grid, as the catalogue's cards (the design system's shop-card): thumbnail, name, rarity,
// and its open listing, or NOT FOR SALE; VIEW on hover opens the token's page, where its owner sells,
// transfers, manages or rents it. A token's listing is a resale, so the price shown is the MANA the order signed
// (or "USD-pegged, paid in MANA"), never credits.

import type { ReactNode } from "react";

import { ShopCard, ShopCardPrice, ChromeLink } from "@dcl/one-ui";
import { shopPath } from "@shop/route-pages";
import type { MyAsset } from "@shop/market/lib/api";
import { CardViewLink } from "../../discovery/components/AssetCard";
import PriceTag from "../../discovery/components/PriceTag";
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

/**
 * `subtitle` replaces the issued number under the name (an account's NFT names its network when it has none), and
 * `badges` follow the rarity label (an account's NFT: its category, body shape, smart, parcel and rental tags).
 */
export default function AssetTile({ asset, subtitle, badges }: { asset: MyAsset; subtitle?: ReactNode; badges?: ReactNode }) {
  const href = shopPath("tokenDetail", { contractAddress: asset.contractAddress, tokenId: asset.tokenId });
  return (
    <ShopCard
      variant="catalogue"
      data-testid="shop-asset-tile"
      name={asset.name}
      subtitle={subtitle ?? (asset.issuedId ? `#${asset.issuedId}` : undefined)}
      badges={badges}
      aria-label={asset.name}
      href={href}
      linkComponent={ChromeLink}
      image={asset.image ?? undefined}
      placeholder={asset.name.slice(0, 1)}
      rarity={asset.rarity ?? asset.category}
      price={asset.isOnSale ? (
        <span data-testid="shop-asset-price">{listingLabel(asset)}</span>
      ) : asset.openRentalId ? (
        <ShopCardPrice kind="none" label={asset.rentalStatus === "executed" ? "Rented" : "Listed for rent"} />
      ) : (
        <PriceTag price={{ kind: "notForSale" }} />
      )}
      actions={<CardViewLink to={href} />}
    />
  );
}
