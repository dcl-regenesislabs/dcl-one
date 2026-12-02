// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. A signed-in
// shopper with an avatar wears them on her own avatar, anyone else on a default mannequin. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import { Modal } from "@dcl/one-ui";
import { useMemo, useState } from "react";

import { fetchProfile } from "../../../data/catalyst/profile";

import { t } from "@shop/discovery/intl";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";
import { conflictingIds, defaultWorn, isWearable, toggleWorn, wornUrns } from "@shop/discovery/lib/outfit";
import { avatarShape, BASE_MALE, dominantShape, isCompatible, itemShapes, requiredShape, shapeLabel } from "@shop/detail/lib/bodyShape";
import { useShopQuery } from "../../discovery/query";
import { useShopWallet } from "../../wallet/context";
import AvatarStage from "./AvatarStage";
import "./fittingroom.css";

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
                profile: wearsOwn ? account! : "default",
                bodyShape: wearsOwn ? undefined : body,
                type: "avatar",
                emote: "fashion",
                disableBackground: true,
                disableFadeEffect: true,
              }}
              unityMode={wearsOwn ? "marketplace" : "builder"}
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
                      disabled={!isWearable(item) || !compatible}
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
