// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import { ShopFittingRoom } from "@dcl/one-ui";
import { useMemo, useState } from "react";

import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { conflictingIds, defaultWorn, isWearable, toggleWorn, wornUrns } from "@shop/discovery/lib/outfit";
import { BASE_MALE, dominantShape, isCompatible, itemShapes, requiredShape, shapeLabel } from "@shop/detail/lib/bodyShape";
import AvatarStage from "@/features/shop/detail/components/AvatarStage";

export default function FittingRoom({ items, onClose }: { items: CatalogItem[]; onClose: () => void }) {
  const target = useMemo(() => requiredShape(items) ?? dominantShape(items), [items]);
  const [worn, setWorn] = useState(() => defaultWorn(items, target));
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
          ? (cover, unavailable) => (
              <AvatarStage
                options={{ urns, profile: "default", bodyShape: body, type: "avatar", emote: "fashion", disableBackground: true, disableFadeEffect: true }}
                cover={cover}
                unavailable={unavailable}
              />
            )
          : undefined
      }
    />
  );
}
