import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import { createRoot } from "react-dom/client";
import { PlacesLiveNow, type PlaceCardData } from "@dcl/one-ui";

document.body.style.margin = "0";

// Five live places: at 1280 px the rail overflows and the next arrow sits over a card.
const cards: PlaceCardData[] = Array.from({ length: 5 }, (_, index) => ({
  id: `place-${index}`,
  title: `Live place ${index + 1}`,
  image: null,
  href: `/places/place-${index}`,
  jumpHref: `/play?position=${index},0`,
  users: 10 + index,
  creator: { name: `Creator ${index + 1}`, href: `/profile/creator-${index}` },
  live: true,
}));

const opened: string[] = [];
Object.assign(window, { opened });

const root = createRoot(document.getElementById("root")!);
function show(loading: boolean, withActions = false) {
  root.render(
    <main style={{ padding: 24 }}>
      <PlacesLiveNow
        title="Live now"
        cards={loading ? [] : cards}
        skeletons={loading ? cards.length : 0}
        renderActions={withActions ? () => <button style={{ height: 48 }}>Favorite</button> : undefined}
        labels={{ previous: "Previous live places", next: "More live places", goTo: (n, title) => `Show ${title} (${n})` }}
        cardLabels={{ by: "By", jumpIn: "Jump in", featured: "Featured", live: "Live" }}
        onOpen={(card, event) => {
          event.preventDefault();
          opened.push(card.id);
        }}
        onJumpIn={(card, event) => {
          event.preventDefault();
          opened.push(`jump:${card.id}`);
        }}
      />
    </main>,
  );
}
Object.assign(window, { showPlacesRail: (loading: boolean) => show(loading, true) });
show(false);
