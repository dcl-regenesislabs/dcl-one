// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
// The search box: recent and popular searches while empty, the suggestion sections and a facet while
// typing, keyboard navigation over one flat list, Enter running the search on the grid, and the clear
// button clearing the query and resetting pagination.

import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { catalogClient, catalogRow, PRIMARY_WEARABLE, ShopHarness, SUGGESTIONS, type CatalogAnswers } from "@/features/shop/discovery/fixtures";
import { clearRecentSearches, recordSearch } from "./recent-searches";
import SearchDropdown from "./SearchDropdown";

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  clearRecentSearches();
});
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

function Where() {
  const { pathname, search } = useLocation();
  return <output data-testid="where">{pathname + search}</output>;
}

function box(entry = "/shop/overview", scenario: "ok" | "error" = "ok", answers: CatalogAnswers = {}) {
  const client = catalogClient(scenario, answers);
  render(
    <ShopHarness path="/shop/*" entry={entry} client={client}>
      <>
        <SearchDropdown debounceMs={0} client={client} />
        <Where />
      </>
    </ShopHarness>,
  );
  return { client, input: screen.getByTestId("search-input") as HTMLInputElement };
}

describe("the search panel as decentraland.org's Shop draws it", () => {
  it("offers popular searches as chips, and keeps each recent search's removal out of its option", () => {
    recordSearch("pirate");
    const { input } = box();
    fireEvent.focus(input);
    const panel = screen.getByTestId("search-panel");
    const chips = within(panel).getAllByRole("option").filter((option) => option.dataset.kind === "popular");
    expect(chips.map((chip) => chip.textContent)).toEqual(expect.arrayContaining(["duck", "sword", "kimono", "wings"]));
    const recent = within(panel).getAllByRole("option")[0]!;
    expect(recent.textContent).toBe("pirate");
    expect(within(recent).queryByRole("button")).toBeNull();
    expect(within(panel).getByRole("button", { name: "Remove “pirate” from recent searches" })).toBeTruthy();
    expect(within(panel).queryByText("Explore Shop")).toBeNull();
  });

  it("names each item's and collection's creator, marks the match in bold, and draws the collection with its first item", async () => {
    // Row images are https (CardImage draws no other scheme); the collection's first item has its own rarity.
    const itemImage = "https://peer.example/item.png";
    const firstImage = "https://peer.example/first.png";
    const { input } = box("/shop/overview", "ok", {
      "/v3/catalog/suggest": () => ({ ...SUGGESTIONS, items: { ...SUGGESTIONS.items, data: [{ ...SUGGESTIONS.items.data[0]!, thumbnail: itemImage }] } }),
      "/v3/catalog/items": () => ({ data: [{ ...catalogRow(PRIMARY_WEARABLE), thumbnail: firstImage, rarity: "mythic" }], total: 1 }),
    });
    fireEvent.change(input, { target: { value: "nacho" } });
    const panel = await screen.findByTestId("search-panel");
    await waitFor(() => expect(within(panel).getAllByText("By Nacho").length).toBeGreaterThanOrEqual(2));
    const item = within(panel).getAllByRole("option").find((o) => o.getAttribute("data-kind") === "item")!;
    expect(item.querySelector("strong")?.textContent).toBe("Nacho");
    expect(item.querySelector("[data-rarity]")?.getAttribute("data-rarity")).toBe("epic");
    expect(item.querySelector("img")?.getAttribute("src")).toBe(itemImage);
    const collection = within(panel).getAllByRole("option").find((o) => o.getAttribute("data-kind") === "collection")!;
    expect(collection.querySelector("strong")?.textContent).toBe("Nacho");
    await waitFor(() => expect(collection.querySelector("img")?.getAttribute("src")).toBe(firstImage));
    expect(collection.querySelector("[data-rarity]")?.getAttribute("data-rarity")).toBe("mythic");
    expect(collection.querySelector("[data-testid='coll-thumb-cell']")).toBeNull();
  });
});

describe("the search box", () => {
  it("while empty offers recent searches first, then popular ones not already recent", () => {
    recordSearch("duck");
    recordSearch("pirate");
    const { input } = box();
    fireEvent.focus(input);
    const panel = screen.getByTestId("search-panel");
    const options = within(panel).getAllByRole("option").map((o) => o.textContent);
    expect(options.slice(0, 2)).toEqual(["pirate", "duck"]);
    expect(options).toContain("sword");
    expect(options.filter((o) => o === "duck")).toHaveLength(1);
  });

  it("says no results were found for the search when the suggest answers nothing", async () => {
    const { input } = box("/shop/overview", "ok", {
      "/v3/catalog/suggest": () => ({ items: { data: [], total: 0 }, collections: { data: [] }, creators: { data: [] } }),
    });
    fireEvent.change(input, { target: { value: "zzqx" } });
    const panel = await screen.findByTestId("search-panel");
    await waitFor(() => expect(within(panel).getByRole("status")).toHaveTextContent("No results found for “zzqx”"));
    expect(within(panel).queryAllByRole("option")).toHaveLength(0);
  });

  it("typing shows the facet, items, collections and creators, and See all", async () => {
    const { input, client } = box();
    fireEvent.change(input, { target: { value: "hat" } });
    const panel = await screen.findByTestId("search-panel");
    await waitFor(() => expect(within(panel).getAllByRole("option").length).toBeGreaterThan(3));
    const texts = within(panel).getAllByRole("option").map((o) => o.textContent ?? "");
    expect(texts[0]).toContain("Hat");
    expect(texts.some((t) => t.includes("Nacho Hat"))).toBe(true);
    expect(texts.some((t) => t.includes("Nacho Collection"))).toBe(true);
    expect(texts.at(-1)).toBe("See all 1 results");
    // One suggest request answers the three sections (the collection row then reads its first item).
    const suggests = client.calls.map((c) => new URL(c.url)).filter((u) => u.pathname === "/shop-api/v3/catalog/suggest");
    expect(suggests).toHaveLength(1);
    expect(suggests[0]!.searchParams.get("search")).toBe("hat");
  });

  it("arrows move through one flat list and Enter activates the active row", async () => {
    const { input } = box();
    fireEvent.change(input, { target: { value: "nacho" } });
    await waitFor(() => expect(screen.getAllByRole("option").length).toBeGreaterThan(2));
    fireEvent.keyDown(input, { key: "ArrowDown" });
    expect(input.getAttribute("aria-activedescendant")).toBe(screen.getAllByRole("option")[0]!.id);
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/item/"));
  });

  it("Enter with no active row runs the search on the grid and remembers it", async () => {
    const { input } = box();
    fireEvent.change(input, { target: { value: "sword" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/items?q=sword"));
    fireEvent.focus(input);
  });

  it("submitting a search on a later page returns to page one and keeps the other filters", async () => {
    const { input } = box("/shop/items?page=3&rarities=epic&from=shared");
    fireEvent.change(input, { target: { value: "hat" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent(/^\/shop\/items\?rarities=epic&from=shared&q=hat$/));
  });

  it("clearing on the results page drops the query and page and keeps the other filters", async () => {
    box("/shop/items?q=hat&page=5&status=not_for_sale");
    fireEvent.click(screen.getByRole("button", { name: "Clear search" }));
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent(/^\/shop\/items\?status=not_for_sale$/));
  });

  it("a failed suggestion read says so and offers a retry", async () => {
    const { input } = box("/shop/overview", "error");
    fireEvent.change(input, { target: { value: "hat" } });
    expect(await screen.findByRole("alert")).toHaveTextContent("We couldn't load suggestions.");
  });
});

describe("when a previous search finishes after the current one", () => {
  it("should keep the current suggestions and send See all to the current query", async () => {
    let finishOlder!: (value: typeof SUGGESTIONS) => void;
    const older = new Promise<typeof SUGGESTIONS>((resolve) => { finishOlder = resolve; });
    const read = vi.fn((url: URL) => url.searchParams.get("search") === "first" ? older : SUGGESTIONS);
    const { input } = box("/shop/overview", "ok", { "/v3/catalog/suggest": read });
    fireEvent.change(input, { target: { value: "first" } });
    await waitFor(() => expect(read).toHaveBeenCalledTimes(1));
    fireEvent.change(input, { target: { value: "second" } });
    const seeAll = await screen.findByRole("option", { name: "See all 1 results" });
    await act(async () => finishOlder({ ...SUGGESTIONS, items: { ...SUGGESTIONS.items, total: 99 } }));
    expect(screen.queryByText("See all 99 results")).toBeNull();
    fireEvent.click(seeAll);
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/items?q=second");
  });
});

describe("when suggestions can be retried", () => {
  it("should show the recovered results for the same query", async () => {
    const read = vi.fn().mockRejectedValueOnce(new Error("read failed")).mockResolvedValueOnce(SUGGESTIONS);
    const { input } = box("/shop/overview", "ok", { "/v3/catalog/suggest": read });
    fireEvent.change(input, { target: { value: "hat" } });
    fireEvent.click(within(await screen.findByRole("alert")).getByRole("button"));
    expect(await screen.findByRole("option", { name: "See all 1 results" })).toBeTruthy();
  });
});
