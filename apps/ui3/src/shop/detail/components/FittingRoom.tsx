// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. A signed-in
// shopper with an avatar wears them on her own avatar when at least one of them fits her body, anyone else
// on a default mannequin of a body the cart fits. Her avatar keeps its saved outfit under the ticked items,
// so unticking one shows what she already wears in that slot, and an item she already wears stays on. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import { Modal } from "@dcl/one-ui";
import { useMemo, useState } from "react";

import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { conflictingIds, defaultWorn, isWearable, toggleWorn, wornUrns } from "@shop/discovery/lib/outfit";
import { avatarShape, BASE_MALE, type BodyShapeUrn, dominantShape, isCompatible, itemShapes, requiredShape, shapeLabel } from "@shop/detail/lib/bodyShape";
import { useWearerProfile } from "../lib/useWearerProfile";
import { useShopWallet } from "../../wallet/context";
import AvatarStage from "./AvatarStage";
import "./fittingroom.css";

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
  const loading = (
    <div className="shop-fitting__empty" role="status">
      {t("itemDetail.previewLoading")}
    </div>
  );

  return (
    <Modal
      title={t("fittingRoom.title")}
      titleHidden
      closeLabel={t("fittingRoom.close")}
      onClose={onClose}
      className="shop-fitting-modal"
    >
      <div className="shop-fitting" data-testid="fitting-room">
        <div className="shop-fitting__stage">
          {urns.length === 0 ? (
            <div className="shop-fitting__empty" role="status">
              <strong>{t("fittingRoom.emptyStageTitle")}</strong>
              <span>{t("fittingRoom.emptyStageBody")}</span>
            </div>
          ) : profileLoading ? (
            // Mounted once with its final avatar, so the stage never draws a mannequin and then her.
            loading
          ) : (
            // Her own avatar in its outfit plus the ticked items, or a default mannequin of the chosen body in exactly
            // those items; toggling one reloads the scene in place.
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
              cover={loading}
              // A browser without WebGL, or a preview that failed: said so, while the list still works.
              unavailable={
                <div className="shop-fitting__empty" role="status">
                  <strong>{t("fittingRoom.previewUnavailableTitle")}</strong>
                  <span>{t("fittingRoom.previewUnavailableBody")}</span>
                </div>
              }
            />
          )}
        </div>
        <div className="shop-fitting__list">
          <h2>{t("fittingRoom.title")}</h2>
          <p>{t("fittingRoom.sub")}</p>
          <ul>
            {items.map((item) => {
              const compatible = isCompatible(item, target);
              const shape = itemShapes(item);
              return (
                <li key={item.id}>
                  <label data-conflict={conflicts.has(item.id) || undefined}>
                    <input
                      type="checkbox"
                      checked={worn.has(item.id)}
                      // Locked until her body is known: the ticks are chosen again for it then.
                      disabled={profileLoading || !isWearable(item) || !compatible}
                      onChange={() => setWorn((w) => toggleWorn(w, item, items))}
                      aria-label={t("fittingRoom.wear", { name: item.name })}
                    />
                    {item.thumbnail ? <img src={item.thumbnail} alt="" width={40} height={40} /> : null}
                    <span className="shop-fitting__name">{item.name}</span>
                    {conflicts.has(item.id) ? (
                      <span className="shop-fitting__tag" title={t("fittingRoom.conflictTooltip")}>
                        {t("fittingRoom.onePerSlot")}
                      </span>
                    ) : null}
                    {!compatible && shape.length === 1 ? <span className="shop-fitting__tag">{t("fittingRoom.shapeOnly", { shape: shapeLabel(shape[0]!) })}</span> : null}
                  </label>
                </li>
              );
            })}
          </ul>
        </div>
      </div>
    </Modal>
  );
}
