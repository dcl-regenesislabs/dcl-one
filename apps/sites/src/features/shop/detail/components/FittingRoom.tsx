// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. A signed-in
// shopper with an avatar wears them on her own avatar, anyone else on a default mannequin. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import { ShopFittingRoom, useShopQuery } from "@dcl/one-ui";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { fetchProfile } from "@web-core/catalyst/profile";
import { useMemo, useState } from "react";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { conflictingIds, defaultWorn, isWearable, toggleWorn, wornUrns } from "@shop/discovery/lib/outfit";
import { avatarShape, BASE_MALE, dominantShape, isCompatible, itemShapes, requiredShape, shapeLabel } from "@shop/detail/lib/bodyShape";
import AvatarStage from "@ui/shop/detail/components/AvatarStage";

export default function FittingRoom({ items, onClose }: { items: CatalogItem[]; onClose: () => void }) {
  const { account } = useShopWallet();
  // The item page's query: one fetch of the shopper's profile serves both.
  const profile = useShopQuery(account ? ["wearer-profile", account] : null, (signal) => fetchProfile(account!, { signal }), { staleMs: 5 * 60_000 });
  const ownShape = account ? avatarShape(profile.data) : null;
  const target = useMemo(() => ownShape ?? requiredShape(items) ?? dominantShape(items), [ownShape, items]);
  const [worn, setWorn] = useState(() => defaultWorn(items, target));
  // Her body becomes known once the profile answers: the ticked set is chosen again for it.
  const [seededFor, setSeededFor] = useState(target);
  if (seededFor !== target) {
    setSeededFor(target);
    setWorn(defaultWorn(items, target));
  }
  const conflicts = useMemo(() => conflictingIds(items), [items]);
  const urns = wornUrns(items, worn, target);
  const body = target ?? BASE_MALE;
  const profileLoading = !!account && profile.isLoading;
  const wearsOwn = !!ownShape;

  return (
    <ShopFittingRoom
      onClose={onClose}
      items={items.map((item) => {
        const shape = itemShapes(item);
        const compatible = isCompatible(item, target);
        return {
          id: item.id,
          name: item.name,
          thumbnail: item.thumbnail,
          worn: worn.has(item.id),
          disabled: !isWearable(item) || !compatible,
          conflict: conflicts.has(item.id),
          shape: !compatible && shape.length === 1 && shape[0] ? shapeLabel(shape[0]) : null,
        };
      })}
      onToggle={(id) => {
        const item = items.find((candidate) => candidate.id === id);
        if (item) setWorn((previous) => toggleWorn(previous, item, items));
      }}
      renderStage={
        urns.length
          ? (cover, unavailable) =>
              // Mounted once with its final avatar, so the stage never draws a mannequin and then her.
              profileLoading ? (
                cover
              ) : (
                // Her own avatar in its outfit plus the ticked items, or a default mannequin of the chosen body in
                // exactly those items.
                <AvatarStage
                  options={{
                    urns,
                    profile: wearsOwn ? account! : "default",
                    bodyShape: wearsOwn ? undefined : body,
                    type: "avatar",
                    emote: "fashion",
                    disableBackground: true,
                    disableFadeEffect: true,
                  }}
                  unityMode={wearsOwn ? "marketplace" : "builder"}
                  cover={cover}
                  unavailable={unavailable}
                />
              )
          : undefined
      }
    />
  );
}
