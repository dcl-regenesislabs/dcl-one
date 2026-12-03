// from: shop@2d3bf62:app/src/components/CollectionCard/CollectionCard.tsx, app/src/components/CollectionThumb/CollectionThumb.tsx (CollectionMosaic, useCollectionPreview), app/src/components/CreatorBadge/CreatorBadge.tsx
import type { ReactNode } from "react";
import { ShopCollectionCard, ShopCollectionMosaic } from "@dcl/one-ui";
import { CardLink } from "./CardLink";
import { shortAddress } from "@shop/model/address";
import { SHOP_BASE } from "../../routes";
import { fetchCollectionItems, type CollectionSummary } from "@shop/discovery/api";
import { useCreatorProfile } from "../hooks";
import { addressAvatarColor, avatarInitial } from "@web-core/profile/avatarColor";
import { useShopQuery } from "../query";
import { shopReads } from "../reads";
const MOSAIC_COUNT = 4;

/** upstream's useCollectionPreview: a collection's first items, one request per collection for its mosaic and count. */
export function useCollectionPreview(contractAddress: string, enabled = true) {
  return useShopQuery(
    enabled ? ["collection-preview", contractAddress] : null,
    (signal) => fetchCollectionItems(contractAddress, { first: MOSAIC_COUNT }, shopReads(signal)),
    {
      staleMs: 5 * 60_000,
    },
  );
}

/**
 * upstream's CollectionThumb: the mosaic for a collection's address, fetching its first items under the same
 * key as the card (one request per collection wherever it shows), with `fallback` while loading or when empty.
 */
export function CollectionThumb({ contractAddress, className, fallback = null }: { contractAddress: string; className?: string; fallback?: ReactNode }) {
  const preview = useCollectionPreview(contractAddress);
  const items = preview.data?.items ?? [];
  if (items.length === 0) return <>{fallback}</>;
  return <ShopCollectionMosaic items={items} className={className} />;
}

export default function CollectionCard({ collection, cover, itemCount }: { collection: CollectionSummary; cover?: string; itemCount?: number }) {
  const { contractAddress, name, creator } = collection;
  const knownCount = itemCount ?? collection.itemCount;
  const needsItems = cover == null || knownCount == null;
  const preview = useCollectionPreview(contractAddress, needsItems);
  const mosaic = cover == null ? (preview.data?.items ?? []) : [];
  const count = knownCount ?? preview.data?.total;
  const { profile } = useCreatorProfile(creator);
  const displayName = profile?.name ? profile.name.charAt(0).toUpperCase() + profile.name.slice(1) : creator ? shortAddress(creator) : "";
  return (
    <ShopCollectionCard
      name={name}
      href={`${SHOP_BASE}/collection/${contractAddress}`}
      linkComponent={CardLink}
      cover={cover}
      items={mosaic}
      count={count}
      creator={
        creator
          ? {
              name: `By ${displayName}`,
              picture: profile?.picture,
              href: `${SHOP_BASE}/items/creator/${creator}`,
              fallback: { initial: avatarInitial(profile?.name, creator), color: addressAvatarColor(creator) },
            }
          : undefined
      }
    />
  );
}
