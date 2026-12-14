// The tokens the Sites root loads.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import { useEffect } from "react";
import { createRoot } from "react-dom/client";
import { useLocation } from "react-router";
import { ShopSavedItems } from "@dcl/one-ui";
import { toCatalogItem } from "@shop/discovery/lib/catalogItem";
import type { FavoriteItem } from "@shop/market/lib/catalog";
import AssetCard from "../../discovery/components/AssetCard";
import { catalogRow, PRIMARY_WEARABLE, ShopHarness } from "../../discovery/fixtures";
import ItemCard from "./ItemCard";
import "../../discovery/components/browselayout.css";
import "../../discovery/pages/items.css";

// The two cards that draw ShopCardFavorite: the catalogue grid's (AssetCard) and the favorites list's (ItemCard).
declare global {
  interface Window {
    cardFavorite: { path: string; toggles: string[] };
  }
}
window.cardFavorite = { path: "", toggles: [] };

function Where() {
  const { pathname } = useLocation();
  useEffect(() => {
    window.cardFavorite.path = pathname;
  }, [pathname]);
  return null;
}

const item = { ...toCatalogItem(catalogRow(PRIMARY_WEARABLE)), priceCredits: 29 };
const saved = (name: string, itemId: string): FavoriteItem => ({
  id: `${PRIMARY_WEARABLE.contractAddress}-${itemId}`,
  key: `${PRIMARY_WEARABLE.contractAddress}-${itemId}`,
  name,
  thumbnail: "",
  contractAddress: PRIMARY_WEARABLE.contractAddress,
  itemId,
  rarity: "epic",
  category: "wearable",
  chainId: 137,
  creator: PRIMARY_WEARABLE.creator,
  isOnSale: true,
  available: 10,
  priceCredits: 12,
});
const toggle = (name: string) => () => {
  window.cardFavorite.toggles.push(name);
};
document.body.style.margin = "0";

createRoot(document.getElementById("root")!).render(
  <ShopHarness entry="/shop/items" session="web3">
    <Where />
    <main className="shop-page shop-items">
      <div className="shop-grid" id="grid">
        <AssetCard item={item} source="grid" creatorName="Test creator" />
      </div>
    </main>
    <ShopSavedItems
      count={2}
      loading={false}
      hasTabs={false}
      updateFailed={false}
      hasMore={false}
      onLoadMore={() => {}}
      exploreHref="/shop/items"
      onExplore={() => {}}
      picker={null}
      suggestions={null}
    >
      <div id="list-saved" style={{ display: "contents" }}>
        <ItemCard item={saved("Saved Hat", "1")} saved onToggleSave={toggle("saved")} />
      </div>
      <div id="list-unsaved" style={{ display: "contents" }}>
        <ItemCard item={saved("Unsaved Hat", "2")} onToggleSave={toggle("unsaved")} />
      </div>
    </ShopSavedItems>
  </ShopHarness>,
);
