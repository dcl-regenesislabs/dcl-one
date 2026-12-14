// @vitest-environment jsdom
import "../../test-setup";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { UnifiedListing } from "@shop/discovery/api";
import { ShopHarness } from "../../discovery/fixtures";
import ItemActivity, { type ItemActivityProps } from "./ItemActivity";

const COLLECTION = "0x00000000000000000000000000000000000c0113";
const listing = (i: number): UnifiedListing =>
  ({ tradeId: `t-${i}`, tokenId: String(100 + i), issuedId: String(i + 1), seller: "0x00000000000000000000000000000000000a11ce", manaWei: `${i + 1}000000000000000000`, priceCredits: 0, listingType: "secondary", contractAddress: COLLECTION, chainId: 137 }) as unknown as UnifiedListing;

function activity(resales: UnifiedListing[]) {
  const props: ItemActivityProps = {
    contractAddress: COLLECTION,
    itemId: "7",
    resales,
    classic: [],
    listingsRead: { loaded: true, failed: null },
    network: "polygon",
    viewer: null,
    bidHref: "/bid",
    tab: "listings",
    onTab: () => undefined,
  };
  return <ShopHarness>{<ItemActivity {...props} />}</ShopHarness>;
}

describe("when the listings shrink under the page shown", () => {
  it("should show the last page that still has rows, never an empty page with no way back", () => {
    const view = render(activity(Array.from({ length: 7 }, (_, i) => listing(i))));
    fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect(screen.getByText("Showing 6-7 of 7")).toBeInTheDocument();
    // A refetch leaves three listings: one page.
    view.rerender(activity(Array.from({ length: 3 }, (_, i) => listing(i))));
    expect(screen.getByText("Showing 1-3 of 3")).toBeInTheDocument();
    expect(within(screen.getByTestId("item-activity")).getAllByTestId("activity-listing")).toHaveLength(3);
  });
});

const ETH_COLLECTION = "0x00000000000000000000000000000000000e7c01";

function ethereumActivity(resales: UnifiedListing[], overrides: Parameters<typeof ShopHarness>[0]["overrides"], tab: ItemActivityProps["tab"] = "listings", loaded = true) {
  const props: ItemActivityProps = {
    contractAddress: ETH_COLLECTION,
    itemId: "3",
    resales,
    classic: [],
    listingsRead: { loaded, failed: null },
    network: "ethereum",
    viewer: null,
    bidHref: "/bid",
    tab,
    onTab: () => undefined,
  };
  return (
    <ShopHarness overrides={overrides}>
      <ItemActivity {...props} />
    </ShopHarness>
  );
}

// Each shown listing's issue-number cell (the second column).
const issueCells = () => within(screen.getByTestId("item-activity")).getAllByTestId("activity-listing").map((row) => within(row).getAllByRole("cell")[1].textContent);

async function sortBy(label: string, option: string) {
  fireEvent.click(screen.getByRole("combobox", { name: label }));
  fireEvent.click(await screen.findByRole("option", { name: option }));
}

describe("when the listings haven't answered yet", () => {
  it("should draw placeholder rows and no summary, never Showing 0-0 of 0", () => {
    render(ethereumActivity([], {}, "listings", false));
    expect(screen.getAllByTestId("activity-placeholder")).toHaveLength(5);
    expect(screen.queryByText(/Showing/)).toBeNull();
    expect(screen.getByRole("table", { name: "Listings" })).toHaveAttribute("aria-busy", "true");
  });
});

describe("when Ethereum listings are sorted by issue number and the feeds sent no numbers", () => {
  // Seven copies, tokens 200..206, whose issue numbers run the other way: the lowest number is on the last token.
  const unnumbered = Array.from({ length: 7 }, (_, i) => ({ ...listing(i), tokenId: String(200 + i), issuedId: null, contractAddress: ETH_COLLECTION, chainId: 1 }) as unknown as UnifiedListing);
  const issued = (tokenId: string) => String(300 - Number(tokenId));

  it("should look up every copy's number, not only the shown page's, and order them all by it", async () => {
    const asked = new Set<string>();
    render(
      ethereumActivity(unnumbered, {
        "/v1/nfts": (u: URL) => {
          const tokenId = u.searchParams.get("tokenId")!;
          asked.add(tokenId);
          return { data: [{ nft: { tokenId, owner: "0x00000000000000000000000000000000000a11ce", issuedId: issued(tokenId) } }], total: 1 };
        },
      }),
    );
    await sortBy("Sort listings", "Issue number");
    await waitFor(() => expect(within(screen.getByTestId("item-activity")).getAllByTestId("activity-listing")).toHaveLength(5));
    expect([...asked].sort()).toEqual(unnumbered.map((l) => l.tokenId!).sort());
    // Lowest numbers first: #94 (token 206) up to #98 (token 202).
    expect(issueCells()).toEqual(["# 94", "# 95", "# 96", "# 97", "# 98"]);
  });

  it("should wait for the numbers before drawing any row, so copies never show in an order it doesn't know", async () => {
    let release: () => void = () => undefined;
    const held = new Promise<void>((r) => (release = r));
    render(
      ethereumActivity(unnumbered, {
        "/v1/nfts": async (u: URL) => {
          const tokenId = u.searchParams.get("tokenId")!;
          await held;
          return { data: [{ nft: { tokenId, owner: "0x00000000000000000000000000000000000a11ce", issuedId: issued(tokenId) } }], total: 1 };
        },
      }),
    );
    await sortBy("Sort listings", "Issue number");
    expect(await screen.findAllByTestId("activity-placeholder")).toHaveLength(5);
    expect(screen.queryAllByTestId("activity-listing")).toHaveLength(0);
    await act(async () => release());
    await waitFor(() => expect(issueCells()).toEqual(["# 94", "# 95", "# 96", "# 97", "# 98"]));
  });

  it("should say so, and list a copy whose number it couldn't read last", async () => {
    render(
      ethereumActivity(unnumbered, {
        "/v1/nfts": (u: URL) => {
          const tokenId = u.searchParams.get("tokenId")!;
          return tokenId === "206" ? { data: [], total: 0 } : { data: [{ nft: { tokenId, owner: "0x00000000000000000000000000000000000a11ce", issuedId: issued(tokenId) } }], total: 1 };
        },
      }),
    );
    await sortBy("Sort listings", "Issue number");
    expect(await screen.findByText(/Some issue numbers could not be loaded/)).toBeInTheDocument();
    expect(issueCells()[0]).toBe("# 95");
  });
});

describe("when the Offers tab reads an item's offers", () => {
  const bid = (i: number) => ({ id: `bid-${i}`, bidder: "0x00000000000000000000000000000000000b1dde", price: `${i + 1}000000000000000000`, createdAt: 1_700_000_000_000, expiresAt: 4_000_000_000_000 });

  it("should read one page at a time, sorted and counted by the server, so offers past the first hundred are reachable", async () => {
    const reads: URL[] = [];
    render(
      ethereumActivity([], { "/v1/bids": (u: URL) => (reads.push(u), { results: Array.from({ length: 5 }, (_, i) => bid(i)), total: 1200 }) }, "offers"),
    );
    expect(await screen.findByText("Showing 1-5 of 1200")).toBeInTheDocument();
    expect(reads[0].searchParams.get("sortBy")).toBe("most_expensive");
    expect(reads[0].searchParams.get("limit")).toBe("5");
    expect(reads[0].searchParams.get("offset")).toBe("0");
    fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect(await screen.findByText("Showing 6-10 of 1200")).toBeInTheDocument();
    expect(reads.at(-1)!.searchParams.get("offset")).toBe("5");
    await sortBy("Sort offers", "Newest");
    await waitFor(() => expect(reads.at(-1)!.searchParams.get("sortBy")).toBe("recently_offered"));
    expect(reads.at(-1)!.searchParams.get("offset")).toBe("0");
  });

  it("should move to the last page that still has offers when the count drops under the page shown", async () => {
    let total = 12;
    render(
      ethereumActivity([], {
        "/v1/bids": (u: URL) => {
          const offset = Number(u.searchParams.get("offset"));
          // The offers on the third page were cancelled between reads: the server now counts three.
          if (offset === 10) total = 3;
          return { results: Array.from({ length: Math.max(0, Math.min(5, total - offset)) }, (_, i) => bid(offset + i)), total };
        },
      }, "offers"),
    );
    expect(await screen.findByText("Showing 1-5 of 12")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    expect(await screen.findByText("Showing 6-10 of 12")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Next page" }));
    await waitFor(() => expect(within(screen.getByTestId("item-activity")).getAllByTestId("activity-offer")).toHaveLength(3));
    expect(screen.getByText("Showing 1-3 of 3")).toBeInTheDocument();
  });
});
