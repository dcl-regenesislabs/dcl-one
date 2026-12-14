import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import { createRoot } from "react-dom/client";
import { PagedRail } from "@dcl/one-ui";

document.body.style.margin = "0";
document.body.style.background = "#fff";

// Four full-width cards with white covers, each a button raised in its card: the arrow has to stay on top of both.
const cards = Array.from({ length: 4 }, (_, index) => (
  <div
    key={index}
    data-card={index}
    style={{ width: "calc(100vw - 32px)", height: 240, scrollSnapAlign: "start", background: "#fff", border: "1px solid #ccc", boxSizing: "border-box" }}
  >
    <button
      type="button"
      style={{ position: "relative", zIndex: 5, width: "100%", height: "100%", background: "transparent", border: 0 }}
      data-testid={`card-${index}`}
    >
      Card {index + 1}
    </button>
  </div>
));

createRoot(document.getElementById("root")!).render(
  <main style={{ padding: 16 }}>
    <PagedRail
      pagination="dots"
      perPage="fit"
      gap={0}
      previousLabel="Show previous live scenes"
      nextLabel="Show next live scenes"
      dotsLabel="live scenes pages"
      pageLabel={(page, pages) => `Page ${page} of ${pages}`}
    >
      {cards}
    </PagedRail>
  </main>,
);
