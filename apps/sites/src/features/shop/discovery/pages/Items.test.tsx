// @vitest-environment jsdom
import "../../test-setup";

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLocation, useNavigate } from "react-router";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import { createShopClient, type ShopClient } from "@shop/api/shop";
import { marketplaceOn } from "../../market/testing-flags";
import { catalogClient, catalogTransport, fixtureHost, COLLECTION, CREATOR, PRIMARY_WEARABLE, ShopHarness, catalogRow, type CatalogScenario, type SessionKind } from "../fixtures";
import { toCatalogItem } from "@shop/discovery/lib/catalogItem";
import { itemsFilterDefaults, itemsGrid } from "@shop/discovery/lib/itemsGrid";
import { invalidateShopQueries, primeShopQuery } from "@shop/discovery/queryCache";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import Items from "./Items";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  invalidateShopQueries();
});
afterEach(() => vi.unstubAllGlobals());

function Where() {
  const { pathname, search } = useLocation();
  const navigate = useNavigate();
  return (
    <>
      <output data-testid="where">{pathname + search}</output>
      <button type="button" onClick={() => navigate(-1)}>Back</button>
      <button type="button" onClick={() => navigate(1)}>Forward</button>
    </>
  );
}

// `marketplace`: the grid as a web3 session with the Marketplace on sees it, resales mixed in (market/access.tsx).
function items(entry = "/shop/items", opts: { scenario?: CatalogScenario; session?: SessionKind; client?: ShopClient; marketplace?: boolean; paginated?: boolean } = {}) {
  if (opts.marketplace) onTestFinished(marketplaceOn());
  return render(
    <ShopHarness path="/shop/*" entry={entry} scenario={opts.scenario} session={opts.session ?? (opts.marketplace ? "web3" : undefined)} client={opts.client}>
      <>
        <Items paginated={opts.paginated} />
        <Where />
      </>
    </ShopHarness>,
  );
}

function lastUrl(client: ShopClient & { calls: { url: string }[] }): URL {
  const catalogue = client.calls.map((c) => new URL(c.url)).filter((u) => u.pathname.includes("/catalog/"));
  return catalogue.at(-1)!;
}

describe("the collectibles grid", () => {
  it("restores a numbered page, pushes page changes and resets the page when filtering", async () => {
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip"));
        return { data: [{ ...PRIMARY_WEARABLE, name: `Item at offset ${skip}` }], total: 120 };
      },
    });
    items("/shop/items?page=2&smart=true&from=shared", { client });
    expect(await screen.findByText("Item at offset 48")).toBeTruthy();
    const pager = screen.getByRole("navigation", { name: "Collectibles pages" });
    expect(within(pager).getByRole("button", { name: "2" })).toHaveAttribute("aria-current", "page");
    fireEvent.click(within(pager).getByRole("button", { name: "3" }));
    expect(await screen.findByText("Item at offset 96")).toBeTruthy();
    expect(screen.getByTestId("where")).toHaveTextContent("page=3");
    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    expect(await screen.findByText("Item at offset 48")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Forward" }));
    expect(await screen.findByText("Item at offset 96")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Remove Smart filter" }));
    expect(await screen.findByText("Item at offset 0")).toBeTruthy();
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/items?from=shared");
  });

  it("clears the previous page's freshness notice while the next page is loading", async () => {
    const client = catalogClient("ok", {
      "/v3/catalog/items": (url: URL) => {
        if (Number(url.searchParams.get("skip")) > 0) return new Promise<never>(() => {});
        return { data: [catalogRow(PRIMARY_WEARABLE)], total: 60, freshness: { complete: false, source: "previous index" } };
      },
    });
    items("/shop/items?status=all", { client });
    expect(await screen.findByTestId("index-notice")).toHaveTextContent("previous index");
    fireEvent.click(within(screen.getByRole("navigation", { name: "Collectibles pages" })).getByRole("button", { name: "2" }));
    expect(await screen.findByTestId("browse-count-skeleton")).toBeTruthy();
    expect(screen.queryByTestId("index-notice")).toBeNull();
  });

  it("replaces an out-of-range page with the final available page", async () => {
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip"));
        return { data: skip < 60 ? [{ ...PRIMARY_WEARABLE, name: `Item at offset ${skip}` }] : [], total: 60 };
      },
    });
    items("/shop/items?page=8", { client });
    expect(await screen.findByText("Item at offset 48")).toBeTruthy();
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/items?page=2");
  });

  it("keeps incremental loading for the campaign grid", async () => {
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => {
        const skip = Number(url.searchParams.get("skip"));
        return { data: [{ ...PRIMARY_WEARABLE, itemId: String(skip + 1), name: `Campaign item ${skip + 1}` }], total: 2 };
      },
    });
    items("/shop/events?page=2", { client, paginated: false });
    expect(await screen.findByText("Campaign item 1")).toBeTruthy();
    expect(screen.queryByRole("navigation", { name: "Collectibles pages" })).toBeNull();
    fireEvent.click(screen.getByTestId("load-more"));
    expect(await screen.findByText("Campaign item 2")).toBeTruthy();
    expect(screen.getByText("Campaign item 1")).toBeTruthy();
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/events?page=2");
  });

  it("loading: skeleton cards and a count shimmer, never zero", () => {
    items("/shop/items", { scenario: "loading" });
    expect(screen.getAllByTestId("skeleton-card").length).toBe(15);
    expect(screen.getByTestId("browse-count-skeleton")).toBeTruthy();
  });

  it("On Sale reads the item-unified feed, one card per item, priced under the rule", async () => {
    const client = catalogClient();
    items("/shop/items", { client, marketplace: true });
    const grid = await screen.findByTestId("grid");
    const cards = await within(grid).findAllByTestId("card");
    expect(cards).toHaveLength(5);
    expect(lastUrl(client).pathname).toBe("/shop-api/v3/catalog/unified");
    expect(lastUrl(client).searchParams.get("groupBy")).toBe("item");
    const byName = (name: string) => cards.filter((c) => within(c).queryByText(name));
    expect(within(byName("Unpriced Cape")[0]!).getByTestId("card-price-unavailable")).toHaveTextContent("Credits price unavailable");
    const resale = byName("Nacho Hat").find((c) => within(c).queryByTestId("card-resale"))!;
    expect(resale.textContent).not.toMatch(/Credit/);
    expect(within(byName("Genesis Boots")[0]!).getByTestId("card-price")).toHaveTextContent("12 MANA");
    expect(screen.getByTestId("browse-count")).toHaveTextContent("5 Items");
  });

  it("a mirror still on its first pass says the list may be incomplete, not sold out", async () => {
    const client = catalogClient("ok", { "/v1/trades-mirror": { ok: true, data: { enabled: true, completedAt: null, inProgress: true } } });
    items("/shop/items", { client });
    expect(await screen.findByTestId("index-notice")).toHaveTextContent("still being indexed (tradesMirror)");
  });

  it("a card links to the item or token page, never confusing the two", async () => {
    items("/shop/items", { marketplace: true });
    const cards = await screen.findAllByTestId("card");
    const hrefs = cards.map((c) => within(c).getByTestId("card-link").getAttribute("href"));
    expect(hrefs).toContain("/shop/item/0x000000000000000000000000000000000000c011/7");
    expect(hrefs).toContain("/shop/token/0x000000000000000000000000000000000000c011/42");
  });

  it("a search defaults to every item (the catalogue feed) sorted by relevance", async () => {
    const client = catalogClient();
    items("/shop/items?q=hat", { client });
    await screen.findAllByTestId("card");
    const url = lastUrl(client);
    expect(url.pathname).toBe("/shop-api/v3/catalog/items");
    expect(url.searchParams.get("search")).toBe("hat");
    expect(url.searchParams.get("sortBy")).toBe("relevance");
    expect(screen.getByTestId("browse-count")).toHaveTextContent("for “hat”");
  });

  it("filters and sort live in the URL, and a chip removes its own filter", async () => {
    const client = catalogClient();
    items("/shop/items?rarities=epic&smart=true", { client });
    await screen.findAllByTestId("card");
    expect(lastUrl(client).searchParams.get("rarity")).toBe("epic");
    expect(lastUrl(client).searchParams.get("isSmart")).toBe("true");
    fireEvent.click(screen.getByRole("combobox", { name: "Sort by" }));
    fireEvent.click(within(screen.getByTestId("sort-select")).getByRole("option", { name: /cheapest/i }));
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("sort=price-asc"));
    await waitFor(() => expect(lastUrl(client).searchParams.get("sortBy")).toBe("cheapest"));
    fireEvent.click(screen.getByRole("button", { name: "Remove Smart filter" }));
    await waitFor(() => expect(screen.getByTestId("where").textContent).not.toContain("smart"));
  });

  it("keeps an older server result visible while the wallet resolves on hydration", () => {
    onTestFinished(marketplaceOn());
    const host = { ...fixtureHost("signedOut"), resolving: true };
    const client = catalogClient();
    const view = render(<ShopHarness entry="/shop/items" host={host} client={client}>{null}</ShopHarness>);

    const { key } = itemsGrid(itemsFilterDefaults("", false), "", false);
    const wearable = toCatalogItem(catalogRow(PRIMARY_WEARABLE));
    primeShopQuery(key!, { items: [wearable], total: 1, meta: { freshness: null } }, Date.now() - 60_000);
    view.rerender(<ShopHarness entry="/shop/items" host={host} client={client}><Items /></ShopHarness>);

    expect(screen.getByTestId("card")).toHaveTextContent(wearable.name);
    expect(screen.queryByTestId("skeleton-card")).toBeNull();
  });

  it.each(["signedOut", "web3"] as const)("waits for the wallet before requesting the %s listings on a cold navigation", async (session) => {
    onTestFinished(marketplaceOn());
    const client = catalogClient();
    const page = (resolving: boolean) => (
      <ShopHarness path="/shop/*" entry="/shop/items?rarities=epic" client={client}>
        <ShopWalletProvider host={{ ...fixtureHost(resolving ? "signedOut" : session), resolving }}>
          <Items />
        </ShopWalletProvider>
      </ShopHarness>
    );
    const view = render(page(true));
    expect(screen.getByTestId("browse-count-skeleton")).toBeTruthy();
    expect(client.calls.filter((call) => call.url.includes("/catalog/unified"))).toHaveLength(0);

    view.rerender(page(false));
    await screen.findAllByTestId("card");
    const reads = client.calls.filter((call) => call.url.includes("/catalog/unified"));
    expect(reads).toHaveLength(1);
    const filters = new URL(reads[0]!.url).searchParams;
    expect(filters.get("rarity")).toBe("epic");
    expect(filters.get("listingType")).toBe(session === "web3" ? null : "primary");
  });

  it("offers a retry for a timed-out catalogue without showing the database diagnostic", async () => {
    const fixture = catalogTransport();
    let timedOut = true;
    const client = createShopClient({
      base: "http://shop.test",
      mode: "canonical",
      signer: null,
      transport: async (request) => {
        if (timedOut && request.url.includes("/catalog/unified")) {
          return { status: 503, body: JSON.stringify({ error: "Service Unavailable", message: "the read ran past its 10 s statement bound: narrow the filters or the page window" }) };
        }
        return fixture(request);
      },
    });
    items("/shop/items", { client });
    const notice = await screen.findByTestId("index-notice");
    expect(notice).toHaveTextContent("Collectibles is temporarily unavailable.");
    expect(notice).not.toHaveTextContent(/statement bound|page window/);
    timedOut = false;
    fireEvent.click(within(notice).getByRole("button", { name: /try again/i }));
    expect((await screen.findAllByTestId("card")).length).toBeGreaterThan(0);
    expect(screen.queryByTestId("index-notice")).toBeNull();
  });

  it("narrows by type with the design's SMART switch, after the sections, and offers no creators or collection search", async () => {
    const client = catalogClient();
    items("/shop/items", { client });
    await screen.findAllByTestId("card");
    const smart = screen.getByRole("switch", { name: /smart/i });
    expect(smart).not.toBeChecked();
    expect(screen.queryByRole("checkbox", { name: /smart/i })).toBeNull();
    expect(screen.queryByRole("button", { name: /filter by type/i })).toBeNull();
    fireEvent.click(smart);
    await waitFor(() => expect(lastUrl(client).searchParams.get("isSmart")).toBe("true"));
    expect(screen.getByRole("switch", { name: /smart/i })).toBeChecked();
    const status = screen.getByRole("button", { name: /^status/i });
    expect(status.compareDocumentPosition(smart) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(screen.queryByRole("combobox", { name: "Creators" })).toBeNull();
    expect(screen.queryByRole("combobox", { name: "Collection" })).toBeNull();
  });

  it("lists the categories under Shop All, closes the browsed one pressed, keeping it, and Shop All pressed shows every category", async () => {
    items("/shop/items?category=wearable");
    await screen.findAllByTestId("card");
    // The design's Shop All: always open, with no chevron.
    const shopAll = screen.getByRole("button", { name: "Shop All" });
    expect(shopAll).not.toHaveAttribute("aria-expanded");
    expect(shopAll).toHaveAttribute("aria-pressed", "false");
    // Without the Marketplace the LAND page sends the visitor to the Overview: no Lands row leads there.
    expect(screen.queryByRole("link", { name: "Lands" })).toBeNull();
    const wearables = screen.getByRole("button", { name: "Wearables" });
    expect(wearables).toHaveAttribute("aria-pressed", "true");
    expect(wearables).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(wearables);
    expect(wearables).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("where").textContent).toContain("category=wearable");
    fireEvent.click(shopAll);
    await waitFor(() => expect(screen.getByTestId("where").textContent).not.toContain("category=wearable"));
    expect(screen.getByRole("button", { name: "Shop All" })).toHaveAttribute("aria-pressed", "true");
  });

  it("the browsed category pressed with a sub-category picked closes and opens again, keeping both", async () => {
    items("/shop/items?category=wearable&subCategory=Hat");
    await screen.findAllByTestId("card");
    const wearables = screen.getByRole("button", { name: "Wearables" });
    // The picked row's groups open as the page loads: Hat sits in Accessories.
    expect(screen.getByRole("button", { name: "Accessories" })).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(wearables);
    expect(wearables).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(wearables);
    expect(wearables).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByTestId("where").textContent).toContain("category=wearable");
    expect(screen.getByTestId("where").textContent).toContain("subCategory=Hat");
    expect(screen.getByRole("button", { name: "Hat" })).toHaveAttribute("aria-pressed", "true");
  });

  it("offers the Lands row with the Marketplace, and not in the app's web view, as the Shop's LAND tab", async () => {
    const view = items("/shop/items", { marketplace: true });
    await screen.findAllByTestId("card");
    expect(await screen.findByRole("link", { name: "Lands" })).toHaveAttribute("href", "/shop/lands");
    view.unmount();
    window.history.replaceState({}, "", "/?view=mobile-iap");
    resetIapModeCache();
    onTestFinished(() => {
      window.history.replaceState({}, "", "/");
      resetIapModeCache();
    });
    items("/shop/items", { marketplace: true });
    await screen.findAllByTestId("card");
    // The Marketplace is on here (its Sale type filter shows): only the web view keeps the row out.
    expect(await screen.findByRole("button", { name: /^Sale type/ })).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Lands" })).toBeNull();
  });

  it("starts the Marketplace's filters folded, and opens one already in use", async () => {
    const head = (name: RegExp) => screen.getAllByRole("button").find((b) => name.test(b.textContent ?? ""))!;
    const view = items("/shop/items?category=wearable", { marketplace: true });
    await screen.findAllByTestId("card");
    for (const name of [/^Body shape/, /^Sale type/]) expect(head(name)).toHaveAttribute("aria-expanded", "false");
    expect(head(/^Price/)).toHaveAttribute("aria-expanded", "true");
    view.unmount();

    items(`/shop/items?category=wearable&bodyShape=female&creators=${CREATOR}`, { marketplace: true });
    await screen.findAllByTestId("card");
    expect(head(/^Body shape/)).toHaveAttribute("aria-expanded", "true");
    expect(head(/^Sale type/)).toHaveAttribute("aria-expanded", "false");
  });

  it("while a filter's results load, holds as many skeletons as cards were showing, not one", async () => {
    const transport = catalogTransport();
    let hold = false;
    const slow = Object.assign((req: Parameters<typeof transport>[0]) => (hold && req.url.includes("/catalog/") ? new Promise<never>(() => {}) : transport(req)), { calls: transport.calls });
    const client = Object.assign(createShopClient({ base: "http://shop.test", mode: "canonical", transport: slow, signer: null }), { calls: transport.calls });
    items("/shop/items", { client });
    const before = (await screen.findAllByTestId("card")).length;
    expect(before).toBeGreaterThan(1);
    hold = true;
    fireEvent.click(screen.getByRole("combobox", { name: "Sort by" }));
    fireEvent.click(within(screen.getByTestId("sort-select")).getByRole("option", { name: /cheapest/i }));
    await waitFor(() => expect(screen.getAllByTestId("skeleton-card")).toHaveLength(before));
  });

  it("Not for Sale reads the catalogue as view cards with no purchase", async () => {
    const client = catalogClient();
    items("/shop/items?status=not_for_sale&priceMin=5", { client });
    const cards = await screen.findAllByTestId("card");
    expect(lastUrl(client).searchParams.get("isOnSale")).toBe("false");
    // Nothing not for sale has a price: no range control, none sent, no chip.
    expect(screen.queryAllByRole("slider")).toHaveLength(0);
    expect(lastUrl(client).searchParams.has("minPriceCredits")).toBe(false);
    expect(screen.queryByRole("button", { name: "Remove Price filter" })).toBeNull();
    for (const card of cards) {
      expect(card.dataset.mode).toBe("view");
      expect(within(card).queryByTestId("card-cart")).toBeNull();
    }
  });

  it("combines body shape and rarity on both feeds and restores them from the URL", async () => {
    const client = catalogClient();
    items("/shop/items?rarities=rare&bodyShape=female", { client });
    await screen.findAllByTestId("card");
    expect(within(screen.getByRole("radiogroup", { name: "Body shape" })).getByRole("radio", { name: "Female" })).toBeChecked();
    expect(lastUrl(client).searchParams.get("rarity")).toBe("rare");
    expect(lastUrl(client).searchParams.get("wearableGender")).toBe("female");
    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Status" })).getByRole("radio", { name: /^All$/ }));
    await waitFor(() => expect(lastUrl(client).pathname).toBe("/shop-api/v3/catalog/items"));
    expect(lastUrl(client).searchParams.get("rarity")).toBe("rare");
    expect(lastUrl(client).searchParams.get("wearableGender")).toBe("female");
    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Body shape" })).getByRole("radio", { name: "Unisex" }));
    await waitFor(() => expect(lastUrl(client).searchParams.get("wearableGender")).toBe("unisex"));
    expect(screen.getByTestId("where")).toHaveTextContent("bodyShape=unisex");
  });

  it("offers the emote attributes only while browsing emotes", async () => {
    items("/shop/items?category=wearable");
    await screen.findAllByTestId("card");
    expect(screen.queryByRole("radiogroup", { name: "Play mode" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "With sound" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "With props" })).toBeNull();
  });

  it("sends the emote attributes on both feeds, restores them from the URL, and a chip removes one", async () => {
    const client = catalogClient();
    items("/shop/items?category=emote&emotePlayMode=loop&emoteSound=true", { client });
    await waitFor(() => expect(lastUrl(client).searchParams.get("emotePlayMode")).toBe("loop"));
    expect(lastUrl(client).pathname).toBe("/shop-api/v3/catalog/unified");
    expect(lastUrl(client).searchParams.get("emoteHasSound")).toBe("true");
    expect(within(screen.getByRole("radiogroup", { name: "Play mode" })).getByRole("radio", { name: "Loop" })).toBeChecked();
    fireEvent.click(screen.getByRole("switch", { name: "With props" }));
    await waitFor(() => expect(lastUrl(client).searchParams.get("emoteHasGeometry")).toBe("true"));
    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Status" })).getByRole("radio", { name: /^All$/ }));
    await waitFor(() => expect(lastUrl(client).pathname).toBe("/shop-api/v3/catalog/items"));
    expect(lastUrl(client).searchParams.get("emotePlayMode")).toBe("loop");
    expect(lastUrl(client).searchParams.get("emoteHasSound")).toBe("true");
    fireEvent.click(screen.getByRole("button", { name: "Remove With sound filter" }));
    await waitFor(() => expect(lastUrl(client).searchParams.has("emoteHasSound")).toBe(false));
    expect(screen.getByTestId("where").textContent).not.toContain("emoteSound");
  });

  it("filters primary offers before sorting, and hides sale type outside On Sale", async () => {
    const client = catalogClient();
    items("/shop/items", { client, marketplace: true });
    await screen.findAllByTestId("card");
    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Sale type" })).getByRole("radio", { name: "From the creator" }));
    fireEvent.click(screen.getByRole("combobox", { name: "Sort by" }));
    fireEvent.click(within(screen.getByTestId("sort-select")).getByRole("option", { name: /cheapest/i }));
    await waitFor(() => expect(lastUrl(client).searchParams.get("sortBy")).toBe("cheapest"));
    expect(lastUrl(client).searchParams.get("listingType")).toBe("primary");
    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Status" })).getByRole("radio", { name: /^Not for Sale$/ }));
    await waitFor(() => expect(lastUrl(client).pathname).toBe("/shop-api/v3/catalog/items"));
    expect(lastUrl(client).searchParams.has("listingType")).toBe(false);
    expect(screen.queryByRole("radiogroup", { name: "Sale type" })).toBeNull();
  });

  it("empty with a query says what was searched", async () => {
    items("/shop/items?q=nothing", { scenario: "empty" });
    const empty = await screen.findByTestId("browse-empty");
    expect(empty).toHaveTextContent("We couldn't find any results for “nothing”");
    expect(within(empty).getByText("nothing").tagName).toBe("B");
  });

  it("a failed read says so and offers a retry", async () => {
    items("/shop/items", { scenario: "error" });
    expect(await screen.findByTestId("browse-error")).toHaveTextContent("Couldn't load items");
    expect(screen.getByTestId("browse-count")).toHaveTextContent("Item count unavailable");
    expect(screen.queryByTestId("browse-empty")).toBeNull();
  });

  it("an index outage is explained instead of an empty grid", async () => {
    items("/shop/items", { scenario: "outage" });
    const notice = await screen.findByTestId("index-notice");
    expect(notice).toHaveTextContent("Collectibles is temporarily unavailable.");
    expect(notice).not.toHaveTextContent("no complete pass yet");
    expect(screen.getByTestId("browse-count")).toHaveTextContent("Item count unavailable");
    expect(screen.queryByTestId("browse-empty")).toBeNull();
    expect(screen.queryByTestId("grid")).toBeNull();
  });

  it("the NAMEs category goes to the NAMEs page", async () => {
    items("/shop/items?category=names");
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/names"));
    expect(screen.getByTestId("where")).not.toHaveTextContent("section=resale");
  });

  it("the NAMEs category opens the NAME resale browse for a visitor with the Marketplace", async () => {
    items("/shop/items?category=names", { marketplace: true });
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/names?section=resale"));
  });

  it("add to cart keeps the listing, not a price", async () => {
    const { shopCart } = await import("@dcl/one-ui/apps/shop/wallet-account");
    shopCart.clear();
    items("/shop/items", { session: "web2" });
    const cards = await screen.findAllByTestId("card");
    const hat = cards.find((c) => within(c).queryByText("Nacho Hat") && !within(c).queryByTestId("card-resale"))!;
    fireEvent.click(within(hat).getByTestId("card-cart"));
    await waitFor(() => expect(shopCart.getSnapshot().lines).toHaveLength(1));
    expect(shopCart.getSnapshot().lines[0]).toMatchObject({ listing: { tradeId: "trade-primary-7", acquisition: "trade" }, method: null, seen: null });
  });
});

describe("creators and a collection in the URL", () => {
  const feedUrl = (client: ShopClient & { calls: { url: string }[] }): URL =>
    client.calls.map((c) => new URL(c.url)).filter((u) => /\/v3\/catalog\/(unified|items)$/.test(u.pathname)).at(-1)!;

  it("a collection and creators in the URL filter the first read; junk in them is ignored", async () => {
    const client = catalogClient();
    items(`/shop/items?collection=${COLLECTION}&creators=${CREATOR},nope`, { client });
    await screen.findAllByTestId("card");
    expect(feedUrl(client).searchParams.get("contractAddress")).toBe(COLLECTION);
    expect(feedUrl(client).searchParams.get("creator")).toBe(CREATOR);
    expect(await screen.findByRole("button", { name: "Remove Nacho Collection filter" })).toBeTruthy();
    // One chip for the creator besides the collection's; the junk address gets none.
    expect(screen.getAllByRole("button", { name: /^Remove .+ filter$/ })).toHaveLength(2);
  });
});

describe("a search across the creator-sales switch", () => {
  it("reads the page again with its running sales once creator sales turn on, and without them once they turn off", async () => {
    const key = `${COLLECTION.toLowerCase()}-${PRIMARY_WEARABLE.itemId}`;
    const client = catalogClient("ok", {
      "/v3/catalog/items": () => ({ data: [catalogRow(PRIMARY_WEARABLE)], total: 1 }),
      "/v3/catalog/unified": (url: URL) => ({
        data: url.searchParams.get("items")?.split(",").includes(key) ? [{ ...PRIMARY_WEARABLE, priceCredits: 14, compareAtCredits: 20 }] : [],
        total: 1,
      }),
    });
    items("/shop/items?q=hat", { client });
    expect(await screen.findByText(PRIMARY_WEARABLE.name)).toBeTruthy();
    expect(screen.queryByTestId("card-sale-badge")).toBeNull();
    act(() => primeRemoteFlags({ "dapps-shop-creator-sales": true }));
    expect(await screen.findByTestId("card-sale-badge")).toBeTruthy();
    act(() => primeRemoteFlags({}));
    await waitFor(() => expect(screen.queryByTestId("card-sale-badge")).toBeNull());
  });
});
