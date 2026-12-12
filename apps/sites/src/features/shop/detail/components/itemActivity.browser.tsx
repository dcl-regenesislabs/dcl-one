// The item page's activity block (Figma pdp-activity) with a fixed answer for each tab: nine listings, seven owners, no
// offers, one block a tab, and nine latest sales. Its browser test measures the blocks against Figma's sizes. Two more
// blocks, for another item, draw a listing with no figure ("MANA only") and an offer, for the price cells' marks.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MemoryRouter } from "react-router";
import { setShopClient } from "@shop/api/document-client";
import { primeShopQuery } from "@shop/discovery/queryCache";
import type { UnifiedListing } from "@shop/discovery/api";
import { catalogClient } from "../../discovery/fixtures";
import ItemActivity, { type ActivityTab } from "./ItemActivity";
import { LatestSales } from "./TradeHistory";

const COLLECTION = "0x00000000000000000000000000000000000c0113";
const SELLER = "0x00000000000000000000000000000000000a11ce";
const avatar = "data:image/svg+xml;utf8," + encodeURIComponent("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'><rect width='24' height='24' fill='#ff4bed'/><circle cx='12' cy='10' r='5' fill='#f6c9a8'/></svg>");
primeShopQuery(["profiles", SELLER], { [SELLER]: { name: "MAMATRAX", picture: avatar, claimed: true } });

const listing = (i: number): UnifiedListing =>
  ({ tradeId: `t-${i}`, tokenId: String(100 + i), issuedId: "1", seller: SELLER, manaWei: "15000000000000000000", priceCredits: 0, listingType: "secondary", contractAddress: COLLECTION, chainId: 137 }) as unknown as UnifiedListing;
// A listing the feed has no figure for: it is priced when it is bought.
const unpriced: UnifiedListing = { ...listing(0), tradeId: "t-unpriced", manaWei: undefined } as unknown as UnifiedListing;
const BIDDER = "0x0000000000000000000000000000000000b1dde7";
const offer = { id: "b-0", bidder: BIDDER, price: "3000000000000000000", expiresAt: Date.now() + 7 * 86_400_000 };
primeShopQuery(["profiles", BIDDER], { [BIDDER]: { name: "Bidder", picture: avatar, claimed: true } });
const owners = Array.from({ length: 7 }, (_, i) => ({ tokenId: String(1000 + i), issuedId: "1", ownerId: SELLER }));
// Nine mints a day ago, as Figma's rows: the seller to the buyer, 2 MANA on Polygon.
const BUYER = "0x0000000000000000000000000000000000000b0b";
primeShopQuery(["profiles", ...[BUYER, SELLER].sort()], { [SELLER]: { name: "MAMATRAX", picture: avatar, claimed: true }, [BUYER]: { name: "Gorillas", picture: avatar, claimed: true } });
const sales = Array.from({ length: 9 }, (_, i) => ({ id: `s-${i}`, itemId: "7", contractAddress: COLLECTION, buyer: BUYER, seller: SELLER, chainId: 137, network: "MATIC", price: "2000000000000000000", timestamp: Date.now() - 86_400_000 - i, tokenId: String(100 + i), txHash: `0x${i}`, type: "mint" }));

setShopClient(
  catalogClient("ok", {
    "/v1/owners": (url: URL) => {
      const skip = Number(url.searchParams.get("skip") ?? 0);
      return { data: owners.slice(skip, skip + 5), total: owners.length };
    },
    "/v1/bids": (url: URL) => (url.searchParams.get("itemId") === "8" ? { results: [offer], total: 1 } : { results: [], total: 0 }),
    "/v1/sales": (url: URL) => {
      const skip = Number(url.searchParams.get("skip") ?? 0);
      return { data: sales.slice(skip, skip + 5), total: sales.length };
    },
  }),
);

function Block({ initial, id = `frame-${initial}`, itemId = "7", resales = Array.from({ length: 9 }, (_, i) => listing(i)) }: { initial: ActivityTab; id?: string; itemId?: string; resales?: UnifiedListing[] }) {
  const [tab, setTab] = useState<ActivityTab>(initial);
  return (
    <div id={id} style={{ background: "#43404a", fontFamily: "Inter, sans-serif", marginBottom: 40 }}>
      <ItemActivity
        contractAddress={COLLECTION}
        itemId={itemId}
        resales={resales}
        classic={[]}
        listingsRead={{ loaded: true, failed: null }}
        network="polygon"
        viewer={null}
        bidHref="/shop/item/x/7/bid"
        tab={tab}
        onTab={setTab}
      />
    </div>
  );
}

/** The three tabs, one block each, at the viewport's width (1200px on desktop). */
function Host() {
  return (
    <div style={{ maxWidth: 1200 }}>
      <Block initial="listings" />
      <Block initial="owners" />
      <Block initial="offers" />
      <Block initial="listings" id="frame-unpriced" itemId="8" resales={[unpriced]} />
      <Block initial="offers" id="frame-offer" itemId="8" resales={[]} />
      <div id="frame-sales" style={{ background: "#43404a", fontFamily: "Inter, sans-serif" }}>
        <LatestSales contractAddress={COLLECTION} itemId="7" />
      </div>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <MemoryRouter>
    <Host />
  </MemoryRouter>,
);
