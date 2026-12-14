import "@dcl/one-ui/foundations/spacing/spacing.css";
import { createRoot } from "react-dom/client";
import { toCatalogItem } from "@shop/discovery/lib/catalogItem";
import AssetCard from "./AssetCard";
import { catalogRow, PRIMARY_WEARABLE, ShopHarness } from "../fixtures";
import "./browselayout.css";
import "../pages/items.css";

const item = { ...toCatalogItem(catalogRow(PRIMARY_WEARABLE)), priceCredits: 29, manaWei: "50000000000000000000" };
// A long discounted pair, the widest a card shows: the two prices must stay on one line and clear of the + button.
const onSale = { ...item, priceCredits: 12345, compareAtCredits: 45678, saleEndsAt: Date.now() + 86_400_000 };
document.body.style.margin = "0";

createRoot(document.getElementById("root")!).render(
  <ShopHarness entry="/shop/items" session="web3">
    <main className="shop-page shop-items">
      <div className="shop-grid">
        <AssetCard item={item} source="grid" creatorName="Test creator" />
        <AssetCard item={onSale} source="grid" creatorName="Test creator" />
      </div>
    </main>
  </ShopHarness>
);
