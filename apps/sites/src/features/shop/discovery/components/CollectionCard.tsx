// from: shop@2d3bf62:app/src/components/CollectionCard/CollectionCard.tsx, app/src/components/CollectionThumb/CollectionThumb.tsx (CollectionMosaic, useCollectionPreview), app/src/components/CreatorBadge/CreatorBadge.tsx
import { ShopCollectionCard, useShopQuery } from "@dcl/one-ui";
import { ShopRouteLink } from "../../components/ShopRouteLink";
import { shortAddress } from "@shop/model/address";
import { SHOP_BASE } from "@shop/route-aliases";
import type { CollectionSummary } from "@shop/discovery/api";
import { useCreatorProfile } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { addressAvatarColor, avatarInitial } from "@web-core/profile/avatarColor";
import { shopReads } from "@/data/lib/shop/reads";
import { collectionPreviewQuery } from "@shop/discovery/lib/collectionPreview";

export default function CollectionCard({ collection, cover, itemCount }: { collection: CollectionSummary; cover?: string; itemCount?: number }) {
  const { contractAddress, name, creator } = collection;
  const knownCount = itemCount ?? collection.itemCount;
  const needsItems = cover == null || knownCount == null;
  const { key, read, staleMs } = collectionPreviewQuery(contractAddress, shopReads);
  const preview = useShopQuery(needsItems ? key : null, read, { staleMs });
  const mosaic = cover == null ? (preview.data?.items ?? []) : [];
  const count = knownCount ?? preview.data?.total;
  const { profile } = useCreatorProfile(creator);
  const displayName = profile?.name ? profile.name.charAt(0).toUpperCase() + profile.name.slice(1) : creator ? shortAddress(creator) : "";
  return (
    <ShopCollectionCard
      name={name}
      href={`${SHOP_BASE}/collection/${contractAddress}`}
      linkComponent={ShopRouteLink}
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
