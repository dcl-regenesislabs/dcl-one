import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/apps/sites/inter.css";
import { useEffect } from "react";
import { createRoot } from "react-dom/client";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { CurrencyTips } from "@dcl/one-ui";
import { BOOK } from "@shop/payment/fixtures";
import { landNetwork } from "@shop/land/contracts";
import { catalogClient, RESELLER, ShopHarness } from "../../discovery/fixtures";
import LandBranch from "./LandBranch";

// The LAND page's price, under the Sites' currency tips on a test build's chains (Sepolia, Polygon Amoy): a parcel
// listed for 1,500 MANA (`price=listed`), or one up for rent at 1 MANA a day (`price=rent`), as the test saves it in
// sessionStorage (`fixture`). No read leaves the page. The page writes that state on <html> once drawn, so the test
// knows which load it is reading.
document.body.style.margin = "0";
window.fetch = async () => new Response("[]", { status: 200, headers: { "content-type": "application/json" } });
const state = sessionStorage.getItem("fixture") ?? "";
const rent = new URLSearchParams(state).get("price") === "rent";

const nft = { id: `${BOOK.land}-77`, activeOrderId: rent ? null : "order-77", category: "parcel", chainId: 1, contractAddress: BOOK.land, createdAt: 0, data: { parcel: { x: "12", y: "-4", description: null, estate: null } }, image: "", issuedId: null, itemId: null, name: "Corner Lot", network: "ETHEREUM", openRentalId: null, owner: RESELLER, tokenId: "77", soldAt: 0, updatedAt: 0, url: "" };
const order = { id: "order-77", marketplaceAddress: `0x${"8".repeat(40)}`, contractAddress: BOOK.land, tokenId: "77", owner: RESELLER, buyer: null, price: "1500000000000000000000", status: "open", expiresAt: 1_900_000_000_000, createdAt: 1_780_000_000_000, updatedAt: 1_780_000_000_000, network: "ETHEREUM", chainId: 1, issuedId: null, tradeId: null };
const rental = { id: "rental-open", nftId: `${BOOK.land}-77`, category: "parcel", searchText: "corner lot", network: "ETHEREUM", chainId: 1, expiration: Date.now() + 86_400_000, signature: "0x", nonces: ["0", "0", "0"], tokenId: "77", contractAddress: BOOK.land, rentalContractAddress: landNetwork(1).rentals, lessor: RESELLER, tenant: null, status: "open", createdAt: 0, updatedAt: 0, startedAt: null, periods: [{ minDays: 1, maxDays: 30, pricePerDay: "1000000000000000000" }], target: "0x0000000000000000000000000000000000000000", rentedDays: null };
const client = catalogClient("ok", {
  "/v1/nfts": { data: [{ nft, order: rent ? null : order, rental: rent ? rental : null }], total: 1 },
  "/v1/items": { data: [], total: 0 },
  "/v3/catalog/unified": { data: [], total: 0 },
  "/v1/bids": { results: [], total: 0 },
  "/v1/rentals-listings": { ok: true, data: { results: [], total: 0 } },
  "/v1/sales": { data: [], total: 0 },
});

function Fixture() {
  useEffect(() => {
    document.documentElement.dataset.fixture = state;
  }, []);
  return (
    <CurrencyTips chains={{ ethereum: 11155111, polygon: 80002 }}>
      <ShopHarness session="web3" client={client}>
        <QueryClientProvider client={new QueryClient()}>
          <LandBranch contractAddress={BOOK.land} tokenId="77" viewer={null} />
        </QueryClientProvider>
      </ShopHarness>
    </CurrencyTips>
  );
}

createRoot(document.getElementById("root")!).render(<Fixture />);
