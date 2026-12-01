// from: marketplace@3bf3662f:webapp/src/components/AssetCard/{AssetCard.tsx,AssetCard.css,utils.tsx
// (formatWeiToAssetCard)}, webapp/src/components/AssetCard/{ParcelTags,EstateTags}/*.tsx (the LAND badges
// of the browse card)
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.
import { ShopLandCard } from "@dcl/one-ui";
import { ShopRouteLink } from "@/features/shop/components/ShopRouteLink";

import type { NftResult } from "@catalyst-api/market/NftResult";
import { nodeMapImage } from "@web-core/thumbnail";
import { landData } from "@shop/land/api";
import { isRentalOpen, maxPriceOfPeriods } from "@shop/land/rentalTerms";

export function landHref(result: NftResult): string {
  return `/shop/token/${result.nft.contractAddress.toLowerCase()}/${result.nft.tokenId}`;
}

export function landBadge(result: NftResult): string {
  const d = landData(result);
  if (d.kind === "parcel") return `${d.x},${d.y}`;
  if (d.kind === "estate") return `${d.size} ${d.size === 1 ? "parcel" : "parcels"}`;
  return "";
}

const COMPACT = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 2 });

export function cardManaText(wei: string | bigint): string {
  const n = Number(typeof wei === "bigint" ? wei : BigInt(wei)) / 1e18;
  if (n === 0) return "0";
  if (n < 0.01) return "0.01";
  return COMPACT.format(n);
}

export default function LandCard({ result, position }: { result: NftResult; position?: number }) {
  const { nft, order } = result;
  const rental = isRentalOpen(result.rental) ? result.rental : null;
  const onSale = order && order.status === "open" ? order : null;
  const d = landData(result);
  const network = nft.network === "MATIC" ? "polygon" : "ethereum";
  const location = d.kind === "parcel" ? landBadge(result) : d.kind === "estate" ? `${d.size.toLocaleString("en-US")} LAND` : undefined;
  return <ShopLandCard name={nft.name} href={landHref(result)} linkLabel={`${nft.name}, ${landBadge(result)}`} linkComponent={ShopRouteLink}
    image={nft.image ? nodeMapImage(nft.image) : undefined} position={position} network={network}
    sale={onSale ? cardManaText(onSale.price) : undefined} rent={rental ? cardManaText(maxPriceOfPeriods(rental)) : undefined} location={location} />;
}
