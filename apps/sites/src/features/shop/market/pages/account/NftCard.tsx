// from: marketplace@3bf3662f:webapp/src/components/AssetCard/AssetCard.tsx (the NFT branch: title, MANA price,
//       network meta, then the Wearable/Emote/Parcel/Estate tags)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.
// One NFT of an account's inventory, on the Shop's card (AssetTile, the design system's shop-card, as My Items
// draws it): the network under the name when there is no issued number, and the Marketplace card's tags as badges.
// A rental is the card's own label (Rented, or Listed for rent), so it is not repeated as a badge, unless the label
// is a sale's price: then the rental is a badge with the same words.

import { ShopGlyph as Icon } from "@dcl/one-ui";
import { categoryIcon, genderIcon } from "../../../discovery/lib/itemIcons";
import type { AccountNft } from "@shop/market/lib/accountInventory";
import AssetTile from "../../components/AssetTile";

const NETWORK: Record<string, string> = { MATIC: "Polygon", ETHEREUM: "Ethereum" };

export default function NftCard({ asset }: { asset: AccountNft }) {
  const cat = asset.category === "wearable" || asset.category === "emote" ? categoryIcon({ category: asset.category, wearableCategory: asset.wearableCategory }) : null;
  const gender = asset.category === "wearable" ? genderIcon(asset.gender) : null;
  const tags = [
    cat ? (
      <span key="category" className="acct-card__icon" title={asset.wearableCategory}>
        <Icon name={cat} size={12} />
      </span>
    ) : null,
    gender ? (
      <span key="gender" className="acct-card__icon" title={asset.gender ?? undefined}>
        <Icon name={gender} size={12} />
      </span>
    ) : null,
    asset.isSmart ? (
      <span key="smart" className="acct-card__icon" title="Smart">
        <Icon name="smart" size={12} />
      </span>
    ) : null,
    asset.parcel ? (
      <span key="parcel" className="acct-card__coord">
        {asset.parcel.x},{asset.parcel.y}
      </span>
    ) : null,
    asset.estateSize != null ? <span key="estate" className="acct-card__coord">{asset.estateSize} LAND</span> : null,
    // A parcel both for sale and offered for rent or held by a tenant: the label is the sale's price, so the rental
    // is a badge, in the words the label would use.
    asset.isOnSale && asset.openRentalId ? (
      <span key="rental" className="acct-card__coord">
        {asset.rentalStatus === "executed" ? "Rented" : "Listed for rent"}
      </span>
    ) : null,
  ].filter(Boolean);
  return (
    <AssetTile
      asset={asset}
      subtitle={asset.issuedId ? `#${asset.issuedId}` : (NETWORK[asset.network] ?? asset.network)}
      badges={tags.length > 0 ? tags : undefined}
    />
  );
}
