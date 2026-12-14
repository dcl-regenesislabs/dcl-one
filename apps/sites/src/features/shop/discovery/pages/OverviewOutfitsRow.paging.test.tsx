// @vitest-environment jsdom
import "../../test-setup";
// The Buy the Look row pages with the design system's NavArrow and PaginationDots, as the Shop's other rails do: at
// most six dots, each standing for its share of the pages.

import { fireEvent, screen, within, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { PRIMARY_WEARABLE, ShopHarness } from "../fixtures";

const paging = vi.hoisted(() => ({ scrolledTo: [] as number[] }));
vi.mock("@web-core/pagedRail", () => ({
  railGeometry: () => ({ pageCount: 11 }),
  railPageFromGeometry: () => 0,
  scrollRailToPage: (_el: unknown, _g: unknown, page: number) => void paging.scrolledTo.push(page),
}));

import OverviewOutfitsRow from "./OverviewOutfitsRow";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  invalidateShopQueries();
});
afterEach(() => {
  vi.unstubAllGlobals();
  paging.scrolledTo.length = 0;
});

const hat = { contractAddress: PRIMARY_WEARABLE.contractAddress, itemId: PRIMARY_WEARABLE.itemId! };
const look = (n: number) => ({ id: `o${n}`, name: `Look ${n}`, thumbnailHash: "", items: [hat], bodyShape: "unisex", gradientFrom: "#112233", gradientTo: "#445566", published: true });

describe("the Buy the Look row's paging", () => {
  it("draws NavArrow buttons and six PaginationDots for eleven pages, each dot paging to its share", async () => {
    render(
      <ShopHarness path="/shop/overview" entry="/shop/overview" overrides={{ "/v1/outfits": { outfits: Array.from({ length: 12 }, (_, i) => look(i + 1)) } }}>
        <OverviewOutfitsRow />
      </ShopHarness>,
    );
    const next = await screen.findByTestId("outfits-row-next");
    expect(next).toHaveAttribute("data-appearance", "filled");
    expect(screen.getByTestId("outfits-row-prev")).toBeDisabled();
    const dots = screen.getByTestId("outfits-row-dots");
    expect(dots).toHaveAttribute("data-appearance");
    const buttons = within(dots).getAllByRole("button");
    expect(buttons).toHaveLength(6);
    expect(buttons.map((b) => b.getAttribute("aria-label"))).toEqual(["Go to page 1", "Go to page 3", "Go to page 5", "Go to page 7", "Go to page 9", "Go to page 11"]);
    fireEvent.click(next);
    fireEvent.click(buttons[5]!);
    expect(paging.scrolledTo).toEqual([1, 10]);
  });
});
