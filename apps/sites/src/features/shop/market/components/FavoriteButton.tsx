// from: shop@2d3bf62:app/src/pages/ItemDetail.tsx (S.Fav / S.FavCount: the title-row heart);
//       marketplace@784c4af4:webapp/src/components/FavoritesCounter/FavoritesCounter.tsx (the heart toggles; the count,
//       once above zero, opens who saved the item). Drawn as Figma's favorite-counter, dark md, on every width.

import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { pdpText } from "@shop/detail/lib/copy";
import { FavoriteCounter, useShopQuery } from "@dcl/one-ui";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchCatalogByIds } from "@shop/market/lib/catalog";
import { fetchFavoriteStats } from "../lib/favoriteStats";
import { shopFavorites, useFavorites } from "../store/favorites";
import SavedBy from "./SavedBy";

export default function FavoriteButton({
  contractAddress,
  itemId,
  name,
}: {
  contractAddress: string;
  itemId: string;
  name: string;
}) {
  const { account } = useShopWallet();
  const favorites = useFavorites();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [delta, setDelta] = useState(0);
  const [showSavedBy, setShowSavedBy] = useState(false);
  const countRef = useRef<HTMLButtonElement>(null);
  const key = `${contractAddress.toLowerCase()}-${itemId}`;
  const saved = !!favorites.items[key];
  useEffect(() => {
    shopFavorites.reloadFor(account);
  }, [account]);
  const stats = useShopQuery(["fav-stats", key, account ?? ""], () => fetchFavoriteStats(key, account), { staleMs: 60_000 });
  const count = stats.data ? Math.max(0, stats.data.count + delta) : undefined;

  async function toggle() {
    setBusy(true);
    setFailed(false);
    const owner = shopFavorites.getState().account;
    const was = saved;
    try {
      const item = shopFavorites.getState().items[key] ?? (await fetchCatalogByIds([key], shopClient()))[0];
      if (!item) throw new Error("Item unavailable");
      if (shopFavorites.getState().account === owner) {
        await shopFavorites.toggle(item);
        setDelta((d) => d + (was ? -1 : 1));
      }
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }

  const error = failed || !!favorites.error;
  const syncing = favorites.status === "loading" || favorites.account !== (account?.toLowerCase() ?? null);
  const savedCount = count !== undefined ? pdpText("itemDetail.savedCount", { count }) : undefined;
  const heartAction = saved ? pdpText("itemDetail.unfavorite", { name }) : pdpText("itemDetail.favorite", { name });
  // A count with no action of its own (zero saves) is plain text the pill hides from assistive technology: the heart
  // names it. A count above zero is its own button, named on its own.
  const heartLabel = count === 0 ? `${heartAction}. ${savedCount}` : heartAction;
  return (
    <span className="shop-fav-wrap" data-failed={error || undefined}>
      <FavoriteCounter
        className="shop-fav__pill"
        theme="dark"
        size="md"
        selected={saved}
        busy={busy || syncing}
        aria-label={heartLabel}
        onToggle={() => void toggle()}
        count={
          count === undefined
            ? undefined
            : count > 0
              ? {
                  text: count.toLocaleString("en-US"),
                  title: savedCount,
                  "aria-label": `${savedCount}. ${pdpText("savedBy.open", { name })}`,
                  "aria-haspopup": "dialog",
                  onClick: () => setShowSavedBy(true),
                  ref: countRef,
                  "data-testid": "fav-count",
                }
              : { text: "0", title: savedCount, "data-testid": "fav-count" }
        }
      />
      {error ? (
        <span className="shop-fav__error" role="alert">
          {pdpText("itemDetail.favoriteFailed")}{" "}
          <button type="button" disabled={busy} onClick={favorites.status === "error" ? () => shopFavorites.retry() : () => void toggle()}>
            {pdpText("itemDetail.favoriteRetry")}
          </button>
        </span>
      ) : null}
      {showSavedBy && createPortal(
        <SavedBy itemKey={key} name={name} onClose={() => setShowSavedBy(false)} returnFocusRef={countRef} />,
        document.body,
      )}
    </span>
  );
}
