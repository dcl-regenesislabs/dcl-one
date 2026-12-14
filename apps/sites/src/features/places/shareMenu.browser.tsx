import "@dcl/one-ui/foundations/colors/colors.css";
import "@dcl/one-ui/foundations/spacing/spacing.css";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { JumpCard, JumpEventActions, PlaceGrid, type PlaceCardData } from "@dcl/one-ui";
import { PlaceCardActions, type ActionNotice } from "./PlaceCardActions";

document.body.style.margin = "0";

// A guest's Explore grid, its Share in the last card of the row, and an upcoming event's jump card.
const cards: PlaceCardData[] = Array.from({ length: 4 }, (_, index) => ({
  id: `place-${index}`,
  title: `Place ${index + 1}`,
  image: null,
  href: `/places/place-${index}`,
  jumpHref: `/play?position=${index},0`,
  users: 10 + index,
  creator: { name: `Creator ${index + 1}`, href: `/profile/creator-${index}` },
}));

function Fixture() {
  const [notice, setNotice] = useState<ActionNotice | null>(null);
  return (
    <main style={{ padding: 24, display: "grid", gap: 48, background: "var(--dcl-neutrals-shadow, #161518)" }}>
      <section data-fixture="places">
        <PlaceGrid
          cards={cards}
          label="Explore all"
          labels={{ by: "By", jumpIn: "Jump in", featured: "Featured", live: "Live" }}
          renderActions={(card, reached) => <PlaceCardActions card={card} identity={null} reached={reached} knownFavorite={false} onNotice={setNotice} />}
        />
        <p role="status">{notice?.message}</p>
      </section>
      <section data-fixture="event" style={{ maxWidth: 560 }}>
        <JumpCard
          kind="event"
          title="Watch Party"
          creator={{ name: "Host" }}
          location={{ parcel: "0,0" }}
          when={{ label: "Tomorrow 8:00 PM", ended: false }}
          actions={
            <JumpEventActions
              state="upcoming"
              remind={{ active: false, pending: false, onToggle: () => {} }}
              share={{ xHref: "https://x.com/intent/post", onCopyLink: () => {} }}
            />
          }
        />
      </section>
    </main>
  );
}

createRoot(document.getElementById("root")!).render(
  <QueryClientProvider client={new QueryClient()}>
    <Fixture />
  </QueryClientProvider>,
);
