// Three suggested cards in a rail's cells, each with its reason as the card's note, for the browser test that measures
// the note's hover reveal (SuggestedNote.browser.test.ts).
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import "@dcl/one-ui/foundations/typography/inter.css";
import { createRoot } from "react-dom/client";
import { Button, ShopCard, ShopSuggestedReason } from "@dcl/one-ui";
import "./rail.css";

const card = (n: number) => (
  <div className="shop-suggested" key={n} data-cell={n}>
    <ShopCard
      variant="catalogue"
      data-testid="card"
      name={`Amethyst Shard Dragon ${n}`}
      href={`/shop/item/0xc0/${n}`}
      creator={{ name: "PeterElf" }}
      rarity="mythic"
      rarityLabel="Mythic"
      price={<span>100</span>}
      note={<ShopSuggestedReason category="activity" />}
      actions={<Button variant="secondary" size="md">Add to cart</Button>}
    />
  </div>
);

createRoot(document.getElementById("root")!).render(
  <div style={{ background: "#43404a", fontFamily: "Inter, sans-serif", padding: 40 }}>
    <div className="shop-rail__track" data-track="" style={{ width: 830, gridAutoColumns: 254 }}>
      {[1, 2, 3].map(card)}
    </div>
  </div>,
);
