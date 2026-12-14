import "@dcl/one-ui/foundations/spacing/spacing.css";
import { createRoot } from "react-dom/client";
import Items from "../pages/Items";
import NamesBrowse from "../../names/NamesBrowse";
import { catalogClient, PRIMARY_WEARABLE, ShopHarness, tokenNft } from "../fixtures";

// The two web Shop pages whose pager sits under a card grid, with more than one page of results each.
const rows = Array.from({ length: 6 }, (_, i) => ({ ...PRIMARY_WEARABLE, itemId: `${i}`, tradeId: `trade-primary-${i}`, name: `Item ${i}` }));
const names = Array.from({ length: 6 }, (_, i) => {
  const { nft, order, rental } = tokenNft();
  return { nft: { ...nft, id: `name-${i}`, category: "ens", data: { ens: { subdomain: `name${i}` } } }, order, rental };
});
const client = catalogClient("ok", {
  "/v3/catalog/unified": () => ({ data: rows, total: 120 }),
  "/v1/nfts": () => ({ data: names, total: 120 }),
});
document.body.style.margin = "0";

createRoot(document.getElementById("root")!).render(
  <ShopHarness entry="/shop/items" client={client}>
    <>
      <Items paginated />
      <NamesBrowse client={client} />
    </>
  </ShopHarness>,
);
