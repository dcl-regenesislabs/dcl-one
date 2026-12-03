// from: shop@3a322cf9:app/src/components/CreatorBadge/CreatorBadge.tsx, app/src/components/CollectionBadge/CollectionBadge.tsx,
//       app/src/pages/ItemDetail.styles.ts (DetailCreator, DetailCollection)
import type { ReactNode } from "react";
import { ShopBadgeSkeleton, ShopCollectionBadge, ShopCreatorBadge } from "@dcl/one-ui";
import { CardLink } from "../../discovery/components/CardLink";
import { SHOP_BASE } from "@shop/route-aliases";
import { useCreatorProfile } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { t } from "@shop/discovery/intl";
import { addressAvatarColor, avatarInitial } from "@web-core/profile/avatarColor";
import { shortAddress } from "@shop/model/address";
export function DetailCreator({ address, size = "md", className }: { address?: string; size?: "md" | "sm"; className?: string }) {
  const { profile, loading } = useCreatorProfile(address);
  if (!address) return null;
  if (loading && size === "md") return <ShopBadgeSkeleton testId="creator-loading" />;
  const own = profile?.name?.trim();
  return (
    <ShopCreatorBadge
      size={size}
      className={className}
      linkComponent={CardLink}
      href={`${SHOP_BASE}/items/creator/${address}`}
      prefix={size === "md" ? t("search.byCreator", { name: "" }) : undefined}
      name={own ? own.charAt(0).toUpperCase() + own.slice(1) : shortAddress(address)}
      picture={profile?.picture}
      fallback={{ initial: avatarInitial(own, address), color: addressAvatarColor(address) }}
    />
  );
}
export function DetailCollection({
  contractAddress,
  name,
  thumbnails,
  label,
}: {
  contractAddress?: string;
  name?: string;
  thumbnails?: string[];
  label?: (name: ReactNode) => ReactNode;
}) {
  return contractAddress && name ? (
    <ShopCollectionBadge linkComponent={CardLink} href={`${SHOP_BASE}/collection/${contractAddress}`} name={name} thumbnails={thumbnails} label={label} />
  ) : null;
}
