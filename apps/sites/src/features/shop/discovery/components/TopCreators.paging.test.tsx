// @vitest-environment jsdom
import "../../test-setup";
// The Top Creators row pages with the design system's NavArrow and PaginationDots, as the Shop's other rails do.

import { fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import { invalidateShopQueries, primeShopQuery } from "@shop/discovery/queryCache";

const paging = vi.hoisted(() => ({ scrolledTo: [] as number[] }));
vi.mock("@web-core/pagedRail", () => ({
  railGeometry: () => ({ pageCount: 3 }),
  railPageFromGeometry: () => 0,
  scrollRailToPage: (_el: unknown, _g: unknown, page: number) => void paging.scrolledTo.push(page),
}));

import TopCreators from "./TopCreators";

afterEach(() => {
  paging.scrolledTo.length = 0;
  invalidateShopQueries();
});

const creator = (n: number) => ({ address: `0x${String(n).padStart(40, "0")}`, name: `Creator ${n}`, face: null, collections: 2, items: 9, totalSales: 40 });

describe("the Top Creators row's paging", () => {
  it("draws NavArrow buttons and PaginationDots, and pages through the track with both", () => {
    primeShopQuery(["shop-top-creators", 30, 30, 8], Array.from({ length: 8 }, (_, i) => creator(i + 1)));
    render(
      <MemoryRouter>
        <TopCreators />
      </MemoryRouter>,
    );
    const next = screen.getByRole("button", { name: "Next" });
    const previous = screen.getByRole("button", { name: "Previous" });
    // NavArrow: its appearance and viewport marks; a raw button has neither.
    expect(next).toHaveAttribute("data-appearance", "filled");
    expect(previous).toBeDisabled();
    const dots = screen.getByTestId("top-creators-dots");
    // PaginationDots: its appearance mark, a named group of one dot a page.
    expect(dots).toHaveAttribute("data-appearance");
    expect(dots).toHaveAttribute("aria-label", "Meet Our Top Creators pages");
    expect(within(dots).getAllByRole("button").map((b) => b.getAttribute("aria-label"))).toEqual(["Go to page 1", "Go to page 2", "Go to page 3"]);
    fireEvent.click(next);
    fireEvent.click(within(dots).getByRole("button", { name: "Go to page 3" }));
    expect(paging.scrolledTo).toEqual([1, 2]);
  });
});
