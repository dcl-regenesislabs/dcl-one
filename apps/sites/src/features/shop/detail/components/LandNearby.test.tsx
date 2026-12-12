// @vitest-environment jsdom
import "../../test-setup";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { LandTile, Tiles } from "@shop/land/tiles";
import LandNearby, { cardsPerView } from "./LandNearby";

const tile = (x: number, y: number, patch: Partial<LandTile> = {}): LandTile => ({
  id: `${x},${y}`,
  x,
  y,
  kind: "owned",
  top: false,
  left: false,
  topLeft: false,
  owner: null,
  name: null,
  estateId: null,
  price: null,
  rentalPricePerDay: null,
  ...patch,
});

/** Ten parcels on sale east of (0,0), one to ten parcels away. */
const tenOnSale: Tiles = Object.fromEntries(Array.from({ length: 10 }, (_, i) => tile(i + 2, 0, { price: 100 + i })).map((t) => [t.id, t]));

const CARD = 420;
const GAP = 16;

/** A layout jsdom does not compute: cards `CARD` wide, ten of them, in a rail `viewport` wide. */
function layout(viewport: number) {
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(CARD);
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(viewport);
  vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockReturnValue(10 * CARD + 9 * GAP);
  // The rail reads the fractional widths: the viewport's and a card's.
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    return { width: /viewport/.test(this.className) ? viewport : CARD } as DOMRect;
  });
}

const scrollTo = HTMLElement.prototype.scrollTo;
beforeEach(() => {
  HTMLElement.prototype.scrollTo = function (options?: ScrollToOptions | number): void {
    const left = typeof options === "object" ? (options.left ?? 0) : (options ?? 0);
    this.scrollLeft = left;
    this.dispatchEvent(new Event("scroll"));
  };
});
afterEach(() => {
  HTMLElement.prototype.scrollTo = scrollTo;
  vi.restoreAllMocks();
});

async function renderNearby() {
  await act(async () => {
    render(
      <MemoryRouter>
        <LandNearby tiles={tenOnSale} parcels={[{ x: 0, y: 0 }]} ownEstateId={null} chainId={1} />
      </MemoryRouter>,
    );
  });
}

const pageDots = () => screen.getAllByRole("button", { name: /^Page \d+$/ });

describe("Explore Nearby LAND", () => {
  it("shows an estate on sale as one card, named by its size", async () => {
    // estate 7: three parcels east of (0,0), priced on one of them; and a parcel on sale further east
    const estate = [tile(3, 1, { estateId: "7", price: 500 }), tile(2, 1, { estateId: "7" }), tile(2, 2, { estateId: "7" })];
    const tiles: Tiles = Object.fromEntries([...estate, tile(6, 0, { price: 100 })].map((t) => [t.id, t]));
    await act(async () => {
      render(
        <MemoryRouter>
          <LandNearby tiles={tiles} parcels={[{ x: 0, y: 0 }]} ownEstateId={null} chainId={1} />
        </MemoryRouter>,
      );
    });
    const cards = screen.getAllByTestId("land-card");
    expect(cards).toHaveLength(2);
    expect(screen.getByRole("link", { name: /3 LAND/ })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: /6,0/ })).toBeInTheDocument();
  });

  it("counts the whole cards that fit, one at least", () => {
    expect(cardsPerView(468, CARD, GAP)).toBe(1);
    expect(cardsPerView(1720, CARD, GAP)).toBe(3);
    expect(cardsPerView(1760, CARD, GAP)).toBe(4);
    expect(cardsPerView(0, CARD, GAP)).toBe(1);
    expect(cardsPerView(300, CARD, GAP)).toBe(1);
  });

  it("pages one card at a time on a phone, so the arrows reach every card", async () => {
    layout(468);
    await renderNearby();
    expect(pageDots()).toHaveLength(10);
    const next = screen.getByRole("button", { name: "Next LAND" });
    for (let i = 0; i < 9; i++) fireEvent.click(next);
    expect(pageDots()[9]).toHaveAttribute("aria-current", "true");
  });

  it("pages as many cards as a desktop row shows", async () => {
    layout(1760);
    await renderNearby();
    // four cards a page over ten: the pages start at cards 1, 5 and 9
    expect(pageDots()).toHaveLength(3);
  });
});
