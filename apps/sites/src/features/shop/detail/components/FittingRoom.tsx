// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. A signed-in
// shopper with an avatar wears them on her own avatar when at least one of them fits her body, anyone else
// on a default mannequin of a body the cart fits. Her avatar keeps its saved outfit under the ticked items,
// so unticking one shows what she already wears in that slot, and an item she already wears stays on. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import { ShopFittingRoom } from "@dcl/one-ui";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { useWearerProfile } from "../lib/useWearerProfile";
import { useMemo, useState } from "react";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { conflictingIds, defaultWorn, isWearable, toggleWorn, wornKey, wornUrns } from "@shop/discovery/lib/outfit";
import { avatarShape, BASE_MALE, type BodyShapeUrn, dominantShape, isCompatible, itemShapes, requiredShape, shapeLabel } from "@shop/detail/lib/bodyShape";
import AvatarStage from "./AvatarStage";

export default function FittingRoom({ items, onClose }: { items: CatalogItem[]; onClose: () => void }) {
  const { account } = useShopWallet();
  const profile = useWearerProfile(account);
  // Her body once her profile settles, held while it is read again (a purchase evicts it), so the room neither
  // resets her ticks nor remounts the stage meanwhile.
  const [settled, setSettled] = useState<{ account: string; shape: BodyShapeUrn | null } | null>(null);
  if (account && !profile.isLoading) {
    const shape = avatarShape(profile.data);
    if (settled?.account !== account || settled.shape !== shape) setSettled({ account, shape });
  }
  const known = account && settled?.account === account ? settled : null;
  const profileLoading = !!account && !known;
  const ownShape = known?.shape ?? null;
  // Her avatar only when the cart holds something it can wear; otherwise the cart's body, so something can be ticked.
  const fitsOwn = !!ownShape && items.some((i) => isWearable(i) && isCompatible(i, ownShape));
  const ownAddress = fitsOwn ? account : null;
  const target = useMemo(() => (fitsOwn ? ownShape : null) ?? requiredShape(items) ?? dominantShape(items), [fitsOwn, ownShape, items]);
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

  return (
    <ShopFittingRoom
      onClose={onClose}
      items={items.map((item) => {
        const shape = itemShapes(item);
        const compatible = isCompatible(item, target);
        return {
          // Its chain too: the two networks' items at a shared address have one catalogue ID.
          id: wornKey(item),
          name: item.name,
          thumbnail: item.thumbnail,
          worn: worn.has(wornKey(item)),
          disabled: profileLoading || !isWearable(item) || !compatible,
          conflict: conflicts.has(wornKey(item)),
          shape: !compatible && shape.length === 1 && shape[0] ? shapeLabel(shape[0]) : null,
        };
      })}
      onToggle={(id) => {
        const item = items.find((candidate) => wornKey(candidate) === id);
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
                    profile: ownAddress ?? "default",
                    bodyShape: ownAddress ? undefined : body,
                    type: "avatar",
                    emote: "fashion",
                    disableBackground: true,
                    disableFadeEffect: true,
                  }}
                  unityMode={ownAddress ? "marketplace" : "builder"}
                  cover={cover}
                  unavailable={unavailable}
                />
              )
          : undefined
      }
    />
  );
}
