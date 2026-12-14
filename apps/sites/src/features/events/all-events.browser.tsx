import { createRoot } from "react-dom/client";
import { AllEvents } from "@dcl/one-ui";

const days = ["2026-12-30", "2026-12-31", "2027-01-01", "2027-01-02"].map((date) => ({
  key: date,
  label: date,
  fullLabel: date,
  isToday: false,
  cards: [
    {
      id: date,
      title: `Event on ${date}`,
      href: `/events?id=${date}`,
      image: null,
      live: false,
      time: { label: "12:00", dateTime: `${date}T12:00:00Z` },
    },
  ],
}));

// Keep the server's unmeasured layout mounted while the viewport changes.
createRoot(document.getElementById("root")!).render(
  <AllEvents days={days} layout="responsive" canGoBack canGoForward onPrevious={() => {}} onNext={() => {}} />,
);
