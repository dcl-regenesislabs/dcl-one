// A suggested rail's cells: a card with its reason as the note and one without, and the skeleton drawn while the row
// loads, with and without the note's room. Its browser test (SuggestedSkeleton.browser.test.ts) checks the skeleton
// grows by what the note adds to a card.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import type { ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { Button, ShopCard, ShopCardSkeleton, ShopSuggestedReason } from "@dcl/one-ui";
import "./rail.css";

const card = (note: boolean) => (
  <ShopCard
    variant="catalogue"
    name="Amethyst Shard Dragon"
    href="/shop/item/0xc0/1"
    creator={{ name: "PeterElf" }}
    rarity="mythic"
    rarityLabel="Mythic"
    price={<span>100</span>}
    note={note ? <ShopSuggestedReason category="activity" /> : undefined}
    actions={<Button variant="secondary" size="md">Add to cart</Button>}
  />
);

// One track each: cells in one grid row would stretch to the tallest and hide a difference.
const track = (name: string, child: ReactNode) => (
  <div className="shop-rail__track" data-track={name} style={{ width: 830, gridAutoColumns: 254 }}>
    <div className="shop-suggested">{child}</div>
  </div>
);

createRoot(document.getElementById("root")!).render(
  <div style={{ background: "#43404a", fontFamily: "Inter, sans-serif", padding: 40 }}>
    {track("card-note", card(true))}
    {track("card", card(false))}
    {track("skeleton-note", <ShopCardSkeleton variant="catalogue" note />)}
    {track("skeleton", <ShopCardSkeleton variant="catalogue" />)}
  </div>,
);
