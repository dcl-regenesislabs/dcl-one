// The tokens the Sites root loads.
import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import "@dcl/one-ui/foundations/layout/layout.css";
import type { AnchorHTMLAttributes } from "react";
import { createRoot } from "react-dom/client";
import { ShopCollectionBadge, ShopCreatorBadge } from "@dcl/one-ui";
import "../itemdetail.css";

// The item page's creator and collection row (`.shop-detail__meta`), with the badges the page draws there, in a column as
// wide as the page's: a short creator with the real long collection, a creator too long for half the row, and both long.
const ROWS = [
  { id: "short", creator: "Guest#af8b", collection: "Club Arnj Lumina II" },
  { id: "long", creator: "A creator whose chosen name goes on far longer than any column", collection: "Lumina" },
  { id: "both", creator: "A creator whose chosen name goes on far longer than any column", collection: "A collection whose name goes on far longer still" },
];

const Link = (props: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string }) => <a {...props} />;

function Row({ id, creator, collection }: (typeof ROWS)[number]) {
  return (
    <div className="shop-detail__meta" id={id}>
      <ShopCreatorBadge size="md" href="#creator" linkComponent={Link} prefix="By " name={creator} fallback={{ initial: creator.charAt(0), color: "#ff2d55" }} />
      <ShopCollectionBadge href="#collection" linkComponent={Link} name={collection} image={null} label={(name) => <>Collection {name}</>} />
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <div className="shop-pdp">
    <div id="column" style={{ width: "var(--column)" }}>
      {ROWS.map((row) => (
        <Row key={row.id} {...row} />
      ))}
    </div>
  </div>,
);
