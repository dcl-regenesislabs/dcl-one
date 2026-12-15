// @vitest-environment jsdom
import "../test-setup";

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { GeneralMana, GeneralPolygonMana } from "@dcl/one-ui";
import { shopCart } from "@dcl/one-ui/apps/shop/wallet-account";
import { invalidateShopQueries, peekShopQuery } from "@shop/discovery/queryCache";
import { landNetwork } from "@shop/land/contracts";
import { COLLECTION, CREATOR, ITEM_ID, ITEM_META, L1_MINT, PRIMARY_WEARABLE, RESALE_WEARABLE, tokenNft, RESELLER, ShopHarness, TOKEN_ID, catalogClient, catalogTransport, defaultAnswers, fixtureHost, type CatalogAnswers, type CatalogScenario, type SessionKind } from "../discovery/fixtures";
import { cartLineId } from "@shop/cart/store";
import type { TransportRequest } from "@shop/api/signer";
import { encodeTokenId, itemIdFromTokenId } from "@shop/detail/lib/token-id";
import { createShopClient, type ShopClient } from "@play/shop/api";
import { BOOK } from "@shop/payment/fixtures";
import { fixtureOfferSource, type OfferScenario } from "./fixtures";
import { ItemDetailRoute } from "./ItemDetail";
import { serverOffer } from "@shop/payment/fixtures";
import { tokenAsset } from "@shop/model/asset";
import { ShopManaHeldContext } from "@dcl/one-ui/apps/shop/capabilities";
import { bindBuyNowTopUp, stashBuyNowTopUp, takeBuyNowReturn } from "../credits/returns";
import { Route, Routes, useNavigate } from "react-router";
import { decodeFunctionData, type Hex } from "viem";
import { ERC20_ABI, LEGACY_MARKETPLACE, LEGACY_MARKETPLACE_ABI, manaToken } from "@shop/market/lib/contracts";
import { fakeChain, fakeWallet } from "../market/testing";
import { marketplaceOn } from "../market/testing-flags";
import type { EvmAddress } from "@shop/model/address";
import { itemAsset, type AssetId } from "@shop/model/asset";
import { CHAIN } from "@shop/model/chain";
import { requireContracts } from "@/data/lib/shop/checkout/chain/contracts";
import { setShopChainReader } from "@/data/lib/shop/checkout/chain/rpc";
import { createFakeChain } from "@dcl/one-ui/apps/shop/checkout/fakes";
// The purchase's network (the item and token routes at an address Ethereum and Polygon share).
import * as catalogFixtures from "../discovery/fixtures";
import { storeMint, web3 } from "@shop/payment/fixtures";
import { liveResolvers, purchaseTargetFor, resolveLine } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import type { OfferSource } from "@shop/checkout/offer-source";
import { offerQuote, offerSettlementKey } from "@shop/model/purchase";
import { unifiedListingToItem } from "@shop/discovery/api";

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("[]", { status: 200, headers: { "content-type": "application/json" } })));
  invalidateShopQueries();
  shopCart.clear();
});

afterEach(() => {
  vi.unstubAllGlobals();
});

function itemPage(opts: { session?: SessionKind; scenario?: CatalogScenario; overrides?: CatalogAnswers; offers?: OfferScenario; itemId?: string; host?: ReturnType<typeof fixtureHost>; remoteFlags?: Record<string, boolean> | null; search?: string; state?: unknown } = {}) {
  return render(
    <ShopHarness
      path="/shop/item/:contractAddress/:itemId"
      entry={{ pathname: `/shop/item/${COLLECTION}/${opts.itemId ?? ITEM_ID}`, search: opts.search ?? "", state: opts.state }}
      session={opts.session ?? "web3"}
      scenario={opts.scenario}
      overrides={opts.overrides}
      offers={opts.offers ? fixtureOfferSource(opts.offers) : undefined}
      host={opts.host}
      remoteFlags={opts.remoteFlags}
    >
      <ItemDetailRoute />
    </ShopHarness>,
  );
}

function tokenPage(opts: { session?: SessionKind; offers?: OfferScenario; host?: ReturnType<typeof fixtureHost>; client?: ShopClient; tokenId?: string; state?: unknown; overrides?: CatalogAnswers } = {}) {
  return render(
    <ShopHarness
      path="/shop/token/:contractAddress/:tokenId"
      entry={{ pathname: `/shop/token/${COLLECTION}/${opts.tokenId ?? TOKEN_ID}`, state: opts.state }}
      session={opts.session ?? "web3"}
      offers={opts.offers ? fixtureOfferSource(opts.offers) : undefined}
      host={opts.host}
      client={opts.client}
      overrides={opts.overrides}
    >
      <ItemDetailRoute />
    </ShopHarness>,
  );
}

describe("the item route (a collection item, sold by its creator)", () => {
  it("loading: the preview and the info column hold skeletons", async () => {
    itemPage({ scenario: "loading" });
    await act(async () => {});
    expect(document.querySelector(".shop-pdp[data-route]")).toBeTruthy();
    const placeholder = screen.getByLabelText("Loading preview");
    expect(placeholder.getAttribute("aria-busy")).toBe("true");
    // The preview box reserves the geometry; the placeholder carries no styling of its own.
    expect(placeholder.parentElement).toBe(screen.getByTestId("item-preview"));
    expect(placeholder.getAttribute("class")).toBeNull();
  });

  it("web3: the item, its stock and upstream's two CTAs; how to pay is Buy now's dialog, never a choice on the page", async () => {
    itemPage({ offers: { kind: "storeMint" } });
    expect(await screen.findByRole("heading", { level: 1, name: "Nacho Hat" })).toBeTruthy();
    expect(screen.getByTestId("detail-rarity-link").getAttribute("href")).toBe("/shop/items?rarities=epic");
    expect(await screen.findByTestId("detail-stock")).toHaveTextContent("Stock 10/1,000");
    expect(screen.getByTestId("detail-utility")).toHaveTextContent("Glows at night");
    expect(await screen.findByTestId("cta-buy-now")).toHaveTextContent("Buy now");
    expect(screen.getByTestId("cta-add-to-cart")).toBeTruthy();
    expect(screen.queryByTestId("pay-credits")).toBeNull();
    expect(screen.queryByTestId("pay-mana")).toBeNull();
    fireEvent.click(screen.getByTestId("cta-buy-now"));
    const dialog = await screen.findByTestId("buy-modal");
    expect(dialog).toHaveAccessibleName("Buy Item — Nacho Hat");
    await waitFor(() => expect(dialog.querySelector("[data-phase]")?.getAttribute("data-phase")).not.toBe("loading"));
    expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("Nacho Hat");
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByTestId("buy-modal")).toBeNull();
  });

  it("draws the collection line with the page item's own picture on its rarity's glow", async () => {
    // Cards load https pictures only, so the item's rows carry one here in place of the fixture's inline SVG.
    const picture = "https://peer.example/item-7.png";
    const withPicture = (answer: unknown) => {
      const page = answer as { data: { itemId?: string; thumbnail?: string }[] };
      return { ...page, data: page.data.map((row) => ({ ...row, thumbnail: picture })) };
    };
    const answers = defaultAnswers();
    itemPage({
      offers: { kind: "storeMint" },
      overrides: {
        "/v3/catalog/unified": (url: URL) => withPicture(answers["/v3/catalog/unified"]!(url)),
        "/v1/items": (url: URL) => withPicture(answers["/v1/items"]!(url)),
      },
    });
    const line = await screen.findByRole("link", { name: "Collection Nacho Collection" });
    expect(line.getAttribute("href")).toBe(`/shop/collection/${COLLECTION}`);
    const thumb = line.querySelector("[data-rarity]");
    expect(thumb?.getAttribute("data-rarity")).toBe("epic");
    await waitFor(() => expect(thumb?.querySelector("img")?.getAttribute("src")).toBe(picture));
  });

  it("links the gender tag to the catalogue's body shape filter, with its own hint", async () => {
    itemPage({ offers: { kind: "storeMint" } });
    const link = await screen.findByTestId("detail-gender-link");
    expect(link.getAttribute("href")).toBe("/shop/items?category=wearable&bodyShape=unisex");
    expect(link).toHaveAttribute("title", "Browse Unisex wearables");
  });

  it("draws the collection picture on the gray glow for a rarity it has no colour for", async () => {
    const answers = defaultAnswers();
    const oddRarity = (answer: unknown) => {
      const page = answer as { data: { rarity?: string }[] };
      return { ...page, data: page.data.map((row) => ({ ...row, rarity: "special" })) };
    };
    itemPage({
      offers: { kind: "storeMint" },
      overrides: {
        "/v3/catalog/unified": (url: URL) => oddRarity(answers["/v3/catalog/unified"]!(url)),
        "/v1/items": (url: URL) => oddRarity(answers["/v1/items"]!(url)),
      },
    });
    const line = await screen.findByRole("link", { name: "Collection Nacho Collection" });
    expect(line.querySelector("[data-rarity]")).toBeNull();
  });

  it("opens the rarity hint on hover and dismisses it with Escape", async () => {
    itemPage({ offers: { kind: "storeMint" } });
    const link = await screen.findByRole("link", { name: /^epic$/i });
    fireEvent.mouseEnter(link);
    const hint = await screen.findByRole("tooltip");
    expect(link).toHaveAccessibleDescription(hint.textContent!);
    expect(link).toHaveAccessibleName(/^epic$/i);
    fireEvent.keyDown(link, { key: "Escape" });
    expect(screen.queryByRole("tooltip")).toBeNull();
    expect(link).not.toHaveAttribute("aria-describedby");
  });

  it("Listings says its read failed, with a retry, rather than that no copy is on sale", async () => {
    onTestFinished(marketplaceOn());
    let ordersUp = false;
    const answers = catalogFixtures.defaultAnswers();
    const unified = answers["/v3/catalog/unified"]!;
    let resaleReads = 0;
    const overrides: CatalogAnswers = {
      // No resale, and the classic order book down until the retry.
      "/v3/catalog/unified": async (url: URL) => {
        if (url.searchParams.get("first") === "100") resaleReads++;
        const answer = (await unified(url)) as { data: Array<{ tokenId?: unknown }>; total: number };
        const data = answer.data.filter((row) => !row.tokenId);
        return { ...answer, data, total: data.length };
      },
      "/v1/orders": () => {
        if (!ordersUp) throw new Error("orders down");
        return { data: [], total: 0 };
      },
    };
    itemPage({ offers: { kind: "storeMint" }, overrides });
    const activity = await screen.findByTestId("item-activity");
    expect((await within(activity).findByRole("alert")).textContent).toContain("This page could not be loaded.");
    expect(activity.textContent).not.toContain("No copies are on sale right now.");
    const readsBefore = resaleReads;
    ordersUp = true;
    fireEvent.click(within(activity).getByRole("button", { name: "Try again" }));
    expect(await within(activity).findByText("No copies are on sale right now.")).toBeTruthy();
    expect(within(activity).queryByRole("alert")).toBeNull();
    // Only the failed read is read again: the resales, which the buy panel reads too, keep their answer.
    expect(readsBefore).toBeGreaterThan(0);
    expect(resaleReads).toBe(readsBefore);
  });

  it("lists the item's resales as MANA-only offers, never with their feed credit figure", async () => {
    onTestFinished(marketplaceOn());
    itemPage({ offers: { kind: "storeMint" } });
    // Figma pdp-activity, Listings: one row a resale, its MANA price and Buy to the copy's page.
    const activity = await screen.findByTestId("item-activity");
    expect(within(activity).getByRole("tab", { name: "Listings" })).toHaveAttribute("aria-selected", "true");
    const rows = await within(activity).findAllByTestId("activity-listing");
    expect(rows).toHaveLength(1);
    expect(rows[0]!.textContent).toContain("MANA");
    expect(activity.textContent).not.toMatch(/Credit/);
    expect(within(rows[0]!).getByTestId("activity-buy").getAttribute("href")).toBe(`/shop/token/${COLLECTION}/${TOKEN_ID}`);
    expect(within(activity).getByText("Showing 1-1 of 1")).toBeTruthy();
  });

  it("an item whose only listing is a resale is not for sale here without the Marketplace, and never asks for it", async () => {
    const asked: (string | null)[] = [];
    const resaleOnly: CatalogAnswers = {
      "/v3/catalog/unified": (url: URL) => {
        const listingType = url.searchParams.get("listingType");
        asked.push(listingType);
        const rows = listingType && listingType !== "secondary" ? [] : [RESALE_WEARABLE];
        return { data: rows, total: rows.length };
      },
    };
    for (const session of ["web2", "web3"] as const) {
      asked.length = 0;
      invalidateShopQueries();
      const view = itemPage({ session, overrides: resaleOnly, offers: { kind: "resale" } });
      expect(await screen.findByText("Not for Sale")).toBeTruthy();
      const info = screen.getByRole("img", { name: "Availability information" });
      expect(info).toHaveAttribute("aria-description", "This item isn't listed for sale right now. Get notified when it becomes available.");
      expect(screen.queryByTestId("price-mana")).toBeNull();
      expect(asked.length).toBeGreaterThan(0);
      expect(asked.every((t) => t === "primary")).toBe(true);
      view.unmount();
    }

    // A web3 session with the rollout on sees the resale as the item's offer.
    onTestFinished(marketplaceOn());
    invalidateShopQueries();
    itemPage({ session: "web3", overrides: resaleOnly, offers: { kind: "resale" } });
    expect(await screen.findByTestId("price-mana")).toBeTruthy();
    // Figma pdp-buy-section, type=secondary: no creator's sale, so the panel says so over the resale and its resellers.
    expect(screen.getByTestId("resale-status").textContent).toContain("Not for Sale");
    expect(screen.getByTestId("item-price").closest(".shop-pay__row")?.textContent).toContain("Resale price");
    expect(screen.getByTestId("resale-mana")).toHaveAttribute("aria-description", "A resale is paid in MANA, Decentraland's currency, on Polygon.");
    expect(screen.getByTestId("view-resellers").textContent).toBe("View all resellers");
    expect(screen.queryByTestId("detail-not-for-sale")).toBeNull();
    // View all resellers scrolls to the resellers' list, under the Shop's pinned bars rather than behind them.
    const scrollTo = vi.spyOn(window, "scrollTo").mockImplementation(() => undefined);
    onTestFinished(() => scrollTo.mockRestore());
    fireEvent.click(screen.getByTestId("view-resellers"));
    expect(within(await screen.findByTestId("item-activity")).getByRole("tab", { name: "Listings" })).toHaveAttribute("aria-selected", "true");
    await waitFor(() => expect(scrollTo).toHaveBeenCalledWith(expect.objectContaining({ behavior: "smooth" })));
    // A visitor who asks for reduced motion lands on the list at once.
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({ matches: query === "(prefers-reduced-motion: reduce)", media: query, addEventListener: () => undefined, removeEventListener: () => undefined }),
    });
    onTestFinished(() => void Reflect.deleteProperty(window, "matchMedia"));
    scrollTo.mockClear();
    fireEvent.click(screen.getByTestId("view-resellers"));
    await waitFor(() => expect(scrollTo).toHaveBeenCalledWith(expect.objectContaining({ behavior: "auto" })));
  });

  it("an item the creator sold out of, listed only as a resale: the resale panel says Sold out, never Out of stock", async () => {
    // A resale row has no stock of its own, so the page reads the creator's from the item's metadata: sold out here.
    const soldOutResale: CatalogAnswers = {
      "/v3/catalog/unified": (url: URL) => {
        const listingType = url.searchParams.get("listingType");
        const rows = listingType && listingType !== "secondary" ? [] : [RESALE_WEARABLE];
        return { data: rows, total: rows.length };
      },
      "/v1/items": { data: [{ ...ITEM_META, available: "0" }], total: 1 },
    };
    // The metadata read is held, so the page first draws the resale with no creator's stock known yet.
    let releaseMeta = (): void => undefined;
    const metaHeld = new Promise<void>((r) => (releaseMeta = r));
    const held: CatalogAnswers = { ...soldOutResale, "/v1/items": async () => (await metaHeld, soldOutResale["/v1/items"]) };
    onTestFinished(marketplaceOn());
    itemPage({ session: "web3", overrides: held, offers: { kind: "resale" } });
    // Figma pdp-buy-section, type=secondary: the panel over the resale, with the creator's "Sold out" beside "Not for Sale".
    expect(await screen.findByTestId("price-mana")).toBeTruthy();
    expect(screen.getByTestId("payment-panel")).toBeTruthy();
    expect(screen.getByTestId("resale-status").textContent).not.toContain("Sold out");
    // Once the metadata lands with the creator's stock at 0, the panel stays and says Sold out.
    releaseMeta();
    await waitFor(() => expect(screen.getByTestId("resale-status").textContent).toContain("Sold out"));
    expect(screen.getByTestId("payment-panel")).toBeTruthy();
    expect(screen.getByTestId("resale-status").textContent).toContain("Not for Sale");
    expect(screen.getByTestId("cta-buy")).toHaveAccessibleName("Buy with MANA");
    expect(screen.getByTestId("view-resellers")).toBeTruthy();
    // The resale is bought, not the creator's stock: no "Stock 0/N" row and no Not-for-Sale section with Out of stock.
    expect(screen.queryByTestId("detail-stock")).toBeNull();
    expect(screen.queryByTestId("detail-not-for-sale")).toBeNull();
    expect(screen.queryByTestId("out-of-stock")).toBeNull();
  });

  it("a web3 visitor keeps the creator's price on screen while the rollout answers and the wider read lands", async () => {
    let answerFlags = (_on: boolean): void => undefined;
    const flags = new Promise<Response>((resolve) => (answerFlags = (on) => resolve(Response.json({ flags: { "dapps-shop-marketplace-features": on }, variants: {} }))));
    vi.stubGlobal("fetch", vi.fn((input: RequestInfo | URL) => (String(input).endsWith("/dapps.json") ? flags : Promise.resolve(new Response("[]", { status: 200 })))));
    let release = (): void => undefined;
    const held = new Promise<void>((r) => (release = r));
    const wider: (string | null)[] = [];
    const answers = defaultAnswers();
    const listing: CatalogAnswers = {
      "/v3/catalog/unified": async (url: URL) => {
        if (url.searchParams.get("itemId") && !url.searchParams.get("listingType")) {
          wider.push(url.searchParams.get("itemId"));
          await held;
        }
        return answers["/v3/catalog/unified"]!(url);
      },
    };
    itemPage({ session: "web3", overrides: listing, offers: { kind: "storeMint" }, remoteFlags: null });
    expect(await screen.findByTestId("detail-stock")).toHaveTextContent("Stock 10/1,000");
    await act(async () => answerFlags(true));
    await waitFor(() => expect(wider.length).toBeGreaterThan(0));
    // The wider read is still out: the primary answer stays, never "Not for Sale".
    expect(screen.queryByText("Not for Sale")).toBeNull();
    expect(screen.getByTestId("detail-stock")).toHaveTextContent("Stock 10/1,000");
    await act(async () => release());
    expect(await screen.findAllByTestId("activity-listing")).not.toHaveLength(0);
  });

  it("the related rail asks for primary sales only without the Marketplace", async () => {
    const asked: (string | null)[] = [];
    const related: CatalogAnswers = {
      "/v3/catalog/related": (url: URL) => {
        asked.push(url.searchParams.get("listingType"));
        return { data: [] };
      },
    };
    const view = itemPage({ session: "web2", overrides: related, offers: { kind: "storeMint" } });
    await waitFor(() => expect(asked.length).toBeGreaterThan(0));
    expect(asked.every((t) => t === "primary")).toBe(true);
    view.unmount();

    onTestFinished(marketplaceOn());
    asked.length = 0;
    invalidateShopQueries();
    itemPage({ session: "web3", overrides: related, offers: { kind: "storeMint" } });
    await waitFor(() => expect(asked).toContain(null));
  });

  it("an Ethereum item's related rail reads its anchor on Ethereum", async () => {
    const networks: (string | null)[] = [];
    const overrides: CatalogAnswers = {
      "/v1/items": { data: [{ ...ITEM_META, name: L1_MINT.name, urn: undefined, chainId: 1, network: "ETHEREUM" }], total: 1 },
      "/v3/catalog/related": (url: URL) => {
        networks.push(url.searchParams.get("network"));
        return { data: [] };
      },
    };
    itemPage({ session: "web2", itemId: L1_MINT.itemId!, overrides });
    expect(await screen.findByRole("heading", { level: 1, name: L1_MINT.name })).toBeTruthy();
    await waitFor(() => expect(networks.length).toBeGreaterThan(0));
    expect(networks).toEqual(networks.map(() => "ETHEREUM"));
  });

  it("a Polygon item at an address Ethereum shares: its rail reads Polygon's anchor and keeps Ethereum's item at the same contract and ID", async () => {
    const networks: (string | null)[] = [];
    const ethereumTwin = { ...PRIMARY_WEARABLE, tradeId: "trade-ethereum-7", name: "Nacho Hat on Ethereum", network: "ETHEREUM", chainId: 1 };
    const overrides: CatalogAnswers = {
      "/v3/catalog/related": (url: URL) => {
        networks.push(url.searchParams.get("network"));
        return { data: [ethereumTwin] };
      },
    };
    itemPage({ session: "web2", overrides, offers: { kind: "storeMint" } });
    const rail = await screen.findByTestId("detail-rail");
    expect(await within(rail).findByText("Nacho Hat on Ethereum")).toBeTruthy();
    expect(networks.length).toBeGreaterThan(0);
    expect(networks).toEqual(networks.map(() => "MATIC"));
  });

  it("an Ethereum listing whose metadata read finds its Polygon twin: the rail still reads Ethereum's anchor", async () => {
    // The metadata read names no network, and the fixture's answers item 3 with a Polygon row (chain 137).
    const networks: (string | null)[] = [];
    const overrides: CatalogAnswers = {
      "/v3/catalog/related": (url: URL) => {
        networks.push(url.searchParams.get("network"));
        return { data: [] };
      },
    };
    itemPage({ session: "web2", itemId: L1_MINT.itemId!, overrides });
    expect(await screen.findByRole("heading", { level: 1, name: L1_MINT.name })).toBeTruthy();
    await waitFor(() => expect(networks.length).toBeGreaterThan(0));
    expect(networks).toEqual(networks.map(() => "ETHEREUM"));
  });

  it("an item only its metadata names, by network and with no chain: the rail reads that network, not the placeholder's", async () => {
    const networks: (string | null)[] = [];
    const overrides: CatalogAnswers = {
      "/v3/catalog/unified": () => ({ data: [], total: 0 }),
      "/v1/items": { data: [{ ...ITEM_META, name: "Name-only Boots", urn: undefined, chainId: undefined, network: "ETHEREUM" }], total: 1 },
      "/v3/catalog/related": (url: URL) => {
        networks.push(url.searchParams.get("network"));
        return { data: [] };
      },
    };
    itemPage({ session: "web2", overrides });
    expect(await screen.findByRole("heading", { level: 1, name: "Name-only Boots" })).toBeTruthy();
    await waitFor(() => expect(networks.length).toBeGreaterThan(0));
    expect(networks).toEqual(networks.map(() => "ETHEREUM"));
  });

  it("the rail's related read waits while the page's placeholder is all it has", async () => {
    let release = (): void => undefined;
    const held = new Promise<void>((r) => (release = r));
    const answers = defaultAnswers();
    const networks: (string | null)[] = [];
    const creatorReads: string[] = [];
    const overrides: CatalogAnswers = {
      "/v3/catalog/unified": async (url: URL) => {
        await held;
        return answers["/v3/catalog/unified"]!(url);
      },
      "/v1/items": async (url: URL) => {
        await held;
        return answers["/v1/items"]!(url);
      },
      "/v3/catalog/items": (url: URL) => {
        if (url.searchParams.get("creator")) creatorReads.push(url.searchParams.get("creator")!);
        return answers["/v3/catalog/items"]!(url);
      },
      "/v3/catalog/related": (url: URL) => {
        networks.push(url.searchParams.get("network"));
        return { data: [] };
      },
    };
    itemPage({ session: "web2", itemId: L1_MINT.itemId!, overrides });
    // The collection and creator tiers settle on the collection's own creator; the item's rows are still out.
    await waitFor(() => expect(creatorReads.length).toBeGreaterThan(0));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(networks).toEqual([]);
    await act(async () => release());
    await waitFor(() => expect(networks.length).toBeGreaterThan(0));
    expect(networks).toEqual(networks.map(() => "ETHEREUM"));
  });

  /** Opens Buy now's dialog and waits for it to settle on a screen. */
  async function openBuyNow() {
    fireEvent.click(await screen.findByTestId("cta-buy-now"));
    const dialog = await screen.findByTestId("buy-modal");
    await waitFor(() => expect(dialog.querySelector("[data-phase]")?.getAttribute("data-phase")).not.toBe("loading"));
    return dialog;
  }

  it("Buy now's dialog shows the MANA balance the page read, without reading it again", async () => {
    const chain = createFakeChain();
    chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
    setShopChainReader(chain);
    onTestFinished(() => setShopChainReader(null));
    const mana = requireContracts(CHAIN.POLYGON).mana.address.toLowerCase();
    const balanceReads = () => chain.calls.filter((c) => c.to.toLowerCase() === mana && c.data.startsWith("0x70a08231")).length;
    itemPage({ session: "web3", offers: { kind: "storeMint" } });
    await waitFor(() => expect(balanceReads()).toBe(1));
    const dialog = await openBuyNow();
    expect(within(dialog).getByTestId("payment-method-step")).toHaveTextContent("Mana Balance:1,000");
    expect(balanceReads()).toBe(1);
  });

  it("web2: credits only, in Buy now's dialog too: no MANA to choose", async () => {
    itemPage({ session: "web2", offers: { kind: "storeMint" } });
    expect(await screen.findByTestId("cta-buy-now")).toHaveTextContent("Buy now");
    const dialog = await openBuyNow();
    expect(within(dialog).queryByTestId("payment-method-step")).toBeNull();
    expect(within(dialog).queryByTestId("pay-mana")).toBeNull();
  });

  it("no quote route yet: the page keeps the listing's credit price, and Buy now says the price can't be checked, with a retry", async () => {
    itemPage();
    expect(await screen.findByTestId("item-price")).toHaveTextContent("12");
    const dialog = await openBuyNow();
    expect(within(dialog).getByTestId("buy-error")).toHaveTextContent("Prices can't be checked right now");
    expect(within(dialog).getByRole("button", { name: "Try again" })).toBeTruthy();
    expect(within(dialog).queryByTestId("buy-modal-buy")).toBeNull();
  });

  it("a credits outage never switches to MANA: Buy now says the price can't be checked", async () => {
    itemPage({ offers: { kind: "storeMint", outage: true } });
    const dialog = await openBuyNow();
    expect(within(dialog).getByTestId("buy-error")).toHaveTextContent("Prices can't be checked right now");
    expect(within(dialog).queryByTestId("buy-modal-buy")).toBeNull();
  });

  it("?buy=resume alone, as any link can carry it, opens nothing", async () => {
    sessionStorage.clear();
    itemPage({ offers: { kind: "storeMint" }, search: "?buy=resume" });
    expect(await screen.findByTestId("cta-buy-now")).toBeTruthy();
    await act(async () => {});
    expect(screen.queryByTestId("buy-modal")).toBeNull();
  });

  /** What Buy now leaves before the pack checkout, bound to the order it created. */
  function leftForStripe(account: string = BOOK.buyer, order = "order-1", lineId = "the-line") {
    const attempt = stashBuyNowTopUp({ path: `/shop/item/${COLLECTION}/${ITEM_ID}`, account, lineId, credits: 12 });
    bindBuyNowTopUp(attempt, order);
  }

  it("?buy=resume reopens on the line the buyer confirmed: one the page no longer shows says so and can't be bought", async () => {
    // The page's line now: the primary sale's trade. The buyer left for Stripe from it, or from a listing since replaced.
    const shown = cartLineId(itemAsset(137, COLLECTION as EvmAddress, ITEM_ID), { tradeId: PRIMARY_WEARABLE.tradeId! });
    for (const [lineId, moved] of [
      [`${shown.split("|")[0]}|trade-gone`, true],
      [shown, false],
    ] as const) {
      sessionStorage.clear();
      invalidateShopQueries();
      leftForStripe(BOOK.buyer, "order-1", lineId);
      const view = itemPage({ offers: { kind: "storeMint" }, search: "?buy=resume", state: { resumeCheckout: true, topUpOrder: "order-1" } });
      const dialog = await screen.findByTestId("buy-modal");
      await waitFor(() => expect(dialog.querySelector("[data-phase]")?.getAttribute("data-phase")).not.toBe("loading"));
      if (moved) {
        expect(await within(dialog).findByTestId("purchase-changed")).toHaveTextContent("This listing changed. Close and review it again.");
        expect(within(dialog).queryByTestId("buy-modal-complete")).toBeNull();
        const buy = within(dialog).queryByTestId("buy-modal-buy");
        if (buy) expect(buy).toBeDisabled();
      } else {
        await act(async () => {});
        expect(screen.queryByTestId("purchase-changed")).toBeNull();
      }
      view.unmount();
    }
  });

  it("?buy=resume from the credits page, for the order this account's Buy now created, reopens the dialog, once", async () => {
    sessionStorage.clear();
    const path = `/shop/item/${COLLECTION}/${ITEM_ID}`;
    leftForStripe();
    itemPage({ offers: { kind: "storeMint" }, search: "?buy=resume", state: { resumeCheckout: true, topUpOrder: "order-1" } });
    const dialog = await screen.findByTestId("buy-modal");
    // Taken: the record cannot reopen it again.
    expect(takeBuyNowReturn(path, BOOK.buyer, "order-1")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await act(async () => {});
    expect(screen.queryByTestId("buy-modal")).toBeNull();
  });

  it("?buy=resume opens nothing for another order's grant, another account's record, or no order at all", async () => {
    for (const [account, state] of [
      [BOOK.buyer, { resumeCheckout: true, topUpOrder: "order-2" }],
      ["0x0000000000000000000000000000000000000002", { resumeCheckout: true, topUpOrder: "order-1" }],
      [BOOK.buyer, undefined],
    ] as const) {
      sessionStorage.clear();
      invalidateShopQueries();
      leftForStripe(account);
      const view = itemPage({ offers: { kind: "storeMint" }, search: "?buy=resume", state });
      expect(await screen.findByTestId("cta-buy-now")).toBeTruthy();
      await act(async () => {});
      expect(screen.queryByTestId("buy-modal")).toBeNull();
      view.unmount();
    }
  });

  it("adding to the cart keeps the listing and the offer the buyer saw, and no chosen method", async () => {
    render(
      <ShopHarness path="/shop/*" entry={`/shop/item/${COLLECTION}/${ITEM_ID}`} session="web3" offers={fixtureOfferSource({ kind: "storeMint" })}>
        <Routes>
          <Route path="item/:contractAddress/:itemId" element={<ItemDetailRoute />} />
          <Route path="cart" element={<output data-testid="cart-page" />} />
        </Routes>
      </ShopHarness>,
    );
    fireEvent.click(await screen.findByTestId("cta-add-to-cart"));
    await waitFor(() => expect(shopCart.getSnapshot().lines).toHaveLength(1));
    const line = shopCart.getSnapshot().lines[0]!;
    expect(line.asset.token).toEqual({ kind: "item", itemId: ITEM_ID });
    expect(line.listing.tradeId).toBe("trade-primary-7");
    expect(line.method).toBeNull();
    expect(line.seen?.sale).toBe("primaryMint");
  });

  it("an unknown item is not available, with a way back", async () => {
    itemPage({ itemId: "404" });
    expect(await screen.findByTestId("item-not-found")).toHaveTextContent("This item isn't available");
  });

  it("a failed read says so and retries", async () => {
    itemPage({ scenario: "error" });
    const error = await screen.findByTestId("item-error");
    expect(error).toHaveTextContent("Couldn't load this item");
    expect(within(error).getByText("Try again")).toBeTruthy();
  });

  it("shows a temporary outage when the item index has no complete pass", async () => {
    itemPage({ scenario: "outage" });
    expect(await screen.findByTestId("index-notice")).toHaveTextContent("Item is temporarily unavailable.");
  });
});

describe("a creator's sale (Figma pdp-buy-section, type=offer)", () => {
  // Item 9 is the fixtures' running sale (14 Credits instead of 20, 3 left), from both listing reads.
  const sale = (coupon: { used: number; checks: { uses: string } } | null = null) => {
    const row = { ...catalogFixtures.saleWearable(), coupon };
    return { "/v3/catalog/shop": () => ({ data: [row], total: 1 }), "/v3/catalog/unified": () => ({ data: [row], total: 1 }) };
  };
  const SALES_ON = { "dapps-shop-creator-sales": true };

  it("should draw the price before the sale and the time left in the buy section's price row, and no sale tag on the name", async () => {
    itemPage({ itemId: "9", offers: { kind: "storeMint" }, remoteFlags: SALES_ON, overrides: sale() });
    const was = await screen.findByTestId("detail-price-was");
    expect(screen.getByTestId("item-price")).toContainElement(was);
    expect(was.textContent).toContain("20");
    expect(screen.getByTestId("item-price")).toContainElement(screen.getByTestId("detail-countdown"));
    expect(screen.queryByTestId("detail-sale-badge")).toBeNull();
    expect(document.querySelector(".shop-pdp__name .shop-saletag")).toBeNull();
  });

  it("should say the few units left at that price when the coupon has more uses left than the stock", async () => {
    itemPage({ itemId: "9", offers: { kind: "storeMint" }, remoteFlags: SALES_ON, overrides: sale({ used: 1, checks: { uses: "1000000" } }) });
    expect((await screen.findByTestId("detail-units-left")).textContent).toBe("Only 3 left at this price");
    expect(screen.queryByTestId("detail-offer-stock")).toBeNull();
  });

  it("should draw the coupon's scale when the coupon runs out with the stock", async () => {
    itemPage({ itemId: "9", offers: { kind: "storeMint" }, remoteFlags: SALES_ON, overrides: sale({ used: 2, checks: { uses: "5" } }) });
    const stock = await screen.findByTestId("detail-offer-stock");
    expect(stock.textContent).toContain("2 of 5 claimed");
    expect(stock.textContent).toContain("40% claimed");
    expect(screen.queryByTestId("detail-units-left")).toBeNull();
  });
});

describe("an item sold out (Figma pdp-buy-section, type=not-on-sale)", () => {
  const soldOut = () => {
    const row = { ...catalogFixtures.PRIMARY_WEARABLE, available: 0 };
    return { "/v3/catalog/shop": () => ({ data: [row], total: 1 }), "/v3/catalog/unified": () => ({ data: [row], total: 1 }) };
  };

  it("should say Not for Sale and Out of stock, then how to be notified", async () => {
    itemPage({ overrides: soldOut(), host: fixtureHost("signedOut", undefined, { onSignIn: () => undefined }) });
    const section = await screen.findByTestId("detail-not-for-sale");
    expect(within(section).getByTestId("item-price").textContent).toBe("Not for Sale");
    expect(within(section).getByTestId("out-of-stock").textContent).toBe("Out of stock");
    expect(within(section).queryByText("Sold out")).toBeNull();
    expect(within(section).getByText("Notify me when available")).toBeTruthy();
    expect(within(section).getByTestId("notify-signin").textContent).toBe("Sign in to get notified");
  });

  it("should offer Buy resale only while a resale of the item is listed", async () => {
    onTestFinished(marketplaceOn());
    const row = { ...catalogFixtures.PRIMARY_WEARABLE, available: 0 };
    const withResales = (resales: unknown[]) => ({
      "/v3/catalog/shop": () => ({ data: [row], total: 1 }),
      "/v3/catalog/unified": () => ({ data: [row, ...resales], total: 1 + resales.length }),
    });
    const none = itemPage({ session: "web3", overrides: withResales([]) });
    expect(await screen.findByTestId("detail-not-for-sale")).toBeTruthy();
    await waitFor(() => expect(screen.queryByTestId("buy-resale")).toBeNull());
    none.unmount();
    invalidateShopQueries();

    itemPage({ session: "web3", overrides: withResales([RESALE_WEARABLE]) });
    expect(await screen.findByTestId("buy-resale")).toBeTruthy();
  });

  it("should show up to three related items on sale, each linking to its page, with View all", async () => {
    itemPage({ overrides: soldOut(), host: fixtureHost("signedOut", undefined, { onSignIn: () => undefined }) });
    const similar = await screen.findByTestId("detail-similar");
    expect(within(similar).getByRole("heading", { name: "Similar products on sale" })).toBeTruthy();
    const links = within(similar).getAllByRole("link").filter((a) => a.getAttribute("href")?.startsWith("/shop/item/"));
    expect(links.length).toBeGreaterThan(0);
    expect(links.length).toBeLessThanOrEqual(3);
    for (const link of links) expect(link).toHaveAccessibleName();
    // The rail shows what's on sale, and so does the list its View all opens.
    const all = new URL(within(similar).getByRole("link", { name: /view all/i }).getAttribute("href")!, "http://shop.test");
    expect(all.searchParams.get("status")).toBe("on_sale");
    expect(all.pathname).toBe(`/shop/collection/${BOOK.collection}`);
  });
});

describe("the description", () => {
  const LONG = "A hat for the discerning nacho, stitched by hand from the finest corn. ".repeat(3).trim();
  const answers: CatalogAnswers = { "/v1/items": { data: [{ ...ITEM_META, data: { wearable: { ...ITEM_META.data.wearable, description: LONG } } }], total: 1 } };

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function layout(scrollHeight: number) {
    vi.stubGlobal(
      "ResizeObserver",
      class {
        cb: () => void;
        constructor(cb: () => void) {
          this.cb = cb;
        }
        observe() {
          this.cb();
        }
        disconnect() {}
      },
    );
    vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(120);
    vi.spyOn(HTMLElement.prototype, "scrollHeight", "get").mockReturnValue(scrollHeight);
  }

  it("a long description that fits the four lines has no Read more", async () => {
    layout(120);
    itemPage({ overrides: answers });
    expect(await screen.findByText(LONG)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Read more" })).toBeNull();
  });

  it("a description the clamp cuts offers Read more, then Show less", async () => {
    layout(240);
    itemPage({ overrides: answers });
    fireEvent.click(await screen.findByRole("button", { name: "Read more" }));
    expect(screen.getByText(LONG)).toHaveAttribute("data-expanded");
    fireEvent.click(screen.getByRole("button", { name: "Show less" }));
    expect(screen.getByText(LONG)).not.toHaveAttribute("data-expanded");
  });
});

describe("the slots the item hides", () => {
  // Entities stay cached for the page's life, keyed by peer: each test reads from its own.
  let peers = 0;
  beforeEach(() => {
    (window as unknown as { __CATALYST_BASE__?: string }).__CATALYST_BASE__ = `https://hides-peer-${++peers}.test`;
  });
  afterEach(() => {
    delete (window as unknown as { __CATALYST_BASE__?: string }).__CATALYST_BASE__;
  });

  function entity(data: Record<string, unknown>) {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input instanceof Request ? input.url : input);
        const body = url.endsWith("/content/entities/active") ? [{ pointers: [ITEM_META.urn], metadata: { data } }] : [];
        return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
      }),
    );
  }

  it("lists what the wearable hides and replaces under Hides, its own slot aside, each with its slot icon", async () => {
    entity({ category: "hat", hides: ["hair", "hat", "eyewear"], replaces: ["tiara"] });
    itemPage();
    const hides = await screen.findByTestId("detail-hides");
    expect(within(hides).getByRole("heading", { name: "Hides" })).toBeTruthy();
    expect(within(hides).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["hair", "eyewear", "tiara"]);
    expect(within(hides).getAllByRole("listitem").every((li) => li.querySelector("svg"))).toBe(true);
    expect(within(hides).queryByRole("link")).toBeNull();
  });

  it("lists the slots a skin covers, each with its icon, its hands body part left to HANDS WEAR", async () => {
    entity({ category: "skin" });
    itemPage();
    const hides = await screen.findByTestId("detail-hides");
    const items = within(hides).getAllByRole("listitem");
    expect(items.map((li) => li.textContent)).toContain("hands wear");
    expect(items.map((li) => li.textContent)).not.toContain("hands");
    expect(items.every((li) => li.querySelector("svg"))).toBe(true);
  });

  it("lists the hands, with their icon, where the entity names them", async () => {
    entity({ category: "skin", hides: ["hands"] });
    itemPage();
    const hides = await screen.findByTestId("detail-hides");
    const hands = within(hides).getAllByRole("listitem").find((li) => li.textContent === "hands");
    expect(hands?.querySelector("svg")).toBeTruthy();
  });

  it("lists only what a top declares, not the hands the platform hides by default", async () => {
    entity({ category: "upper_body", hides: ["lower_body"] });
    itemPage();
    const hides = await screen.findByTestId("detail-hides");
    expect(within(hides).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["lower body"]);
  });

  // The page has its answer once the hides query holds it: [] for nothing hidden, null for an entity it couldn't read.
  const hidesAnswer = () => peekShopQuery<string[] | null>(["item-hides", ITEM_META.urn]);

  it("lists only the slot names of an entity whose lists hold something else, and keeps the page up", async () => {
    entity({ category: "hat", hides: ["hair", null, 3, { slot: "eyewear" }], replaces: "tiara" });
    itemPage();
    const hides = await screen.findByTestId("detail-hides");
    expect(within(hides).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["hair"]);
    expect(screen.getByRole("heading", { level: 1 })).toBeTruthy();
  });

  it("shows no Hides for a wearable that hides nothing", async () => {
    entity({ category: "hat" });
    itemPage();
    await waitFor(() => expect(hidesAnswer()).toEqual([]));
    expect(screen.getByTestId("detail-tags")).toBeTruthy();
    expect(screen.queryByTestId("detail-hides")).toBeNull();
  });

  it("shows no Hides for a wearable whose entity can't be read", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async (input: RequestInfo | URL) => {
        const url = String(input instanceof Request ? input.url : input);
        return url.endsWith("/content/entities/active")
          ? new Response("unavailable", { status: 503 })
          : new Response("[]", { status: 200, headers: { "content-type": "application/json" } });
      }),
    );
    itemPage();
    await waitFor(() => expect(hidesAnswer()).toBeNull());
    expect(screen.getByTestId("detail-tags")).toBeTruthy();
    expect(screen.queryByTestId("detail-hides")).toBeNull();
  });
});

describe("the token route (one existing copy)", () => {
  beforeEach(() => marketplaceOn());
  it("a web2 account holding Polygon MANA buys a Polygon resale; on Ethereum it sees the price, and Buy says what it takes", async () => {
    onTestFinished(marketplaceOn());
    // The same resale's offer on Ethereum: what the server quotes for the Ethereum copy.
    const ethereumResale: OfferSource = async (queries, session) => {
      const offer = serverOffer({ asset: tokenAsset(CHAIN.ETHEREUM, BOOK.collection, TOKEN_ID), kind: "wearable", sale: "secondary", price: { usdWei: 10n ** 18n }, venues: { mana: BOOK.ethMarketplace }, call: { kind: "accept" } }, session);
      return Object.fromEntries(queries.map((q) => [q.key, offer]));
    };
    const page = (chain?: { chainId: number; network: string }) => {
      const row = catalogFixtures.tokenNft();
      const overrides: CatalogAnswers = chain ? { "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") && !url.searchParams.get("owner") ? { data: [{ ...row, nft: { ...row.nft, ...chain } }], total: 1 } : { data: [], total: 0 }) } : {};
      return render(
        <ShopManaHeldContext.Provider value={true}>
          <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${COLLECTION}/${TOKEN_ID}`} session="web2" overrides={overrides} offers={chain ? ethereumResale : fixtureOfferSource({ kind: "resale" })}>
            <ItemDetailRoute />
          </ShopHarness>
        </ShopManaHeldContext.Provider>,
      );
    };
    const polygon = page();
    expect(await screen.findByTestId("payment-panel")).toBeTruthy();
    polygon.unmount();
    invalidateShopQueries();
    page({ chainId: 1, network: "ETHEREUM" });
    // On sale on Ethereum, never "Not for Sale": the price, Buy opening what it takes, and no cart (that needs a web3 wallet).
    const buy = await screen.findByTestId("cta-buy-guide");
    expect(screen.queryByTestId("detail-not-for-sale")).toBeNull();
    expect(screen.queryByTestId("cta-buy")).toBeNull();
    expect(screen.getByTestId("cta-add-to-cart")).toBeDisabled();
    fireEvent.click(buy);
    expect(screen.getByTestId("buy-guide").textContent).toContain("MANA on Ethereum");
  });

  it("a web2 session sees the token but no resale to buy: resales are the Marketplace's", async () => {
    tokenPage({ session: "web2", offers: { kind: "resale" } });
    expect(await screen.findByRole("heading", { level: 1, name: "Nacho Hat #42" })).toBeTruthy();
    expect(screen.queryByTestId("payment-panel")).toBeNull();
    expect(screen.queryByTestId("cta-buy")).toBeNull();
  });

  it("web3 resale: MANA is the only choice", async () => {
    tokenPage({ session: "web3", offers: { kind: "resale" } });
    expect(await screen.findByTestId("cta-buy")).toHaveTextContent("Buy with MANA");
    expect(screen.queryByTestId("pay-credits")).toBeNull();
  });

  it("with the NFT index down, the token page shows the failed read with its retry, and sells the resale once the index answers", async () => {
    // The token's own read decides which network's copy the catalogue resale is (an address can be shared), so until it
    // answers nothing is for sale, and nothing says "Not for Sale" either.
    const tokenId = encodeTokenId(ITEM_ID, 42n);
    const transport = catalogTransport("ok", {
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") === ITEM_ID ? { data: [{ ...RESALE_WEARABLE, tokenId }], total: 1 } : defaultAnswers()["/v3/catalog/unified"]!(url)),
    });
    const nftReads: string[] = [];
    let indexDown = true;
    const nftsDown = async (req: TransportRequest) => {
      if (!new URL(req.url, "http://shop.test").pathname.endsWith("/v1/nfts")) return transport(req);
      nftReads.push(req.url);
      if (indexDown) return { status: 503, body: JSON.stringify({ error: "Service Unavailable" }) };
      return { status: 200, body: JSON.stringify({ data: [], total: 0 }) };
    };
    tokenPage({ tokenId, session: "web3", offers: { kind: "resale" }, client: createShopClient({ base: "http://shop.test", mode: "canonical", transport: nftsDown, signer: null }) });
    // A direct link has no card to name the item meanwhile, so the whole page is the failed read.
    const failed = await screen.findByTestId("item-error");
    expect(nftReads.length).toBeGreaterThan(0);
    expect(screen.queryByText("Not for Sale")).toBeNull();
    expect(screen.queryByTestId("cta-buy")).toBeNull();

    indexDown = false;
    fireEvent.click(within(failed).getByRole("button"));
    const buy = await screen.findByTestId("cta-buy");
    expect(buy).toHaveTextContent("Buy with MANA");
    await waitFor(() => expect(buy).toBeEnabled());
    expect(screen.queryByTestId("payment-outage")).toBeNull();
  });

  it("an Ethereum collections-v1 token: the rail reads its own item, not the one its ID would shift to", async () => {
    // A v1 token ID doesn't carry its item: 42 would shift to item 0. The NFT row resolves it to item 7.
    expect(itemIdFromTokenId("42")).toBe("0");
    const row = tokenNft();
    const nft = { ...row.nft, id: `${COLLECTION}-42`, tokenId: "42", issuedId: "42", itemId: ITEM_ID, network: "ETHEREUM", chainId: 1 };
    const ethereumRow = (itemId: string, name: string) => ({ ...L1_MINT, itemId, name, tradeId: `trade-ethereum-${itemId}` });
    const asked: { itemId: string | null; network: string | null }[] = [];
    const client = catalogClient("ok", {
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") === "42" && !url.searchParams.get("owner") ? { data: [{ ...row, nft, order: null }], total: 1 } : { data: [], total: 0 }),
      "/v3/catalog/related": (url: URL) => {
        asked.push({ itemId: url.searchParams.get("itemId"), network: url.searchParams.get("network") });
        return { data: [ethereumRow("0", "Other Boots"), ethereumRow(ITEM_ID, "Self Boots")] };
      },
    });
    tokenPage({ tokenId: "42", session: "web2", client });
    const rail = await screen.findByTestId("detail-rail");
    expect(await within(rail).findByText("Other Boots")).toBeTruthy();
    expect(within(rail).queryByText("Self Boots")).toBeNull();
    expect(asked.length).toBeGreaterThan(0);
    expect(asked).toEqual(asked.map(() => ({ itemId: ITEM_ID, network: "ETHEREUM" })));
  });

  it("an Ethereum collections-v1 token's details come from its own item, never from item 0, and from none while no row names one", async () => {
    // A v1 token ID doesn't carry its item: 42 would shift to item 0.
    const row = tokenNft();
    const itemReads: string[] = [];
    const answers = defaultAnswers();
    const reads = (itemId: string | null) => ({
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") === "42" && !url.searchParams.get("owner") ? { data: [{ ...row, nft: { ...row.nft, id: `${COLLECTION}-42`, tokenId: "42", issuedId: "42", itemId, network: "ETHEREUM", chainId: 1 }, order: null }], total: 1 } : { data: [], total: 0 }),
      "/v1/items": (url: URL) => {
        if (url.searchParams.get("itemId")) itemReads.push(url.searchParams.get("itemId")!);
        return answers["/v1/items"]!(url);
      },
    });
    const named = tokenPage({ tokenId: "42", session: "web2", client: catalogClient("ok", reads(ITEM_ID)) });
    await screen.findByRole("heading", { level: 1 });
    await waitFor(() => expect(itemReads).toContain(ITEM_ID));
    expect(itemReads).not.toContain("0");
    named.unmount();

    invalidateShopQueries();
    itemReads.length = 0;
    tokenPage({ tokenId: "42", session: "web2", client: catalogClient("ok", reads(null)) });
    await screen.findByRole("heading", { level: 1 });
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(itemReads).toEqual([]);
  });

  /** Ethereum token 42 at the collection's address, whose NFT row names no catalogue item, and the rail's reads. */
  function itemlessEthereumToken() {
    const row = tokenNft();
    const nft = { ...row.nft, id: `${COLLECTION}-42`, tokenId: "42", issuedId: "42", itemId: null, network: "ETHEREUM", chainId: 1 };
    const asked: { itemId: string | null; network: string | null }[] = [];
    const creatorReads: string[] = [];
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") === "42" && !url.searchParams.get("owner") ? { data: [{ ...row, nft, order: null }], total: 1 } : { data: [], total: 0 }),
      "/v3/catalog/items": (url: URL) => {
        if (url.searchParams.get("creator")) creatorReads.push(url.searchParams.get("creator")!);
        return answers["/v3/catalog/items"]!(url);
      },
      "/v3/catalog/related": (url: URL) => {
        asked.push({ itemId: url.searchParams.get("itemId"), network: url.searchParams.get("network") });
        return { data: [] };
      },
    });
    return { client, asked, creatorReads };
  }

  /** A card's item for token 42 at the collection's address, as the navigation hands it over. */
  const tokenCard = (network: string, chainId: number, itemId: string) => ({
    item: { id: `card-${network}-42`, name: "Card Boots", creator: CREATOR, contractAddress: COLLECTION, itemId, tokenId: "42", category: "wearable", rarity: "common", network, chainId, thumbnail: "", priceCredits: 0, gender: null, isSmart: false },
  });

  it("a token page's Offers are that copy's: read by its token, not its item", async () => {
    onTestFinished(marketplaceOn());
    const client = catalogClient("ok", { "/v1/bids": { results: [], total: 0 } });
    tokenPage({ session: "web3", client });
    const activity = await screen.findByTestId("item-activity");
    fireEvent.click(within(activity).getByRole("tab", { name: "Offers" }));
    await waitFor(() => expect(client.calls.some((c) => c.url.includes("/v1/bids"))).toBe(true));
    const bids = new URL(client.calls.find((c) => c.url.includes("/v1/bids"))!.url, "http://shop.test");
    expect(bids.searchParams.get("tokenId")).toBe(TOKEN_ID);
    expect(bids.searchParams.get("itemId")).toBeNull();
  });

  it("an Ethereum collections-v1 token whose item can't be named shows no item activity, never another item's", async () => {
    onTestFinished(marketplaceOn());
    const { client } = itemlessEthereumToken();
    tokenPage({ tokenId: "42", session: "web3", client, state: tokenCard("ETHEREUM", 1, ITEM_ID) });
    expect(await screen.findByRole("heading", { level: 1 })).toBeTruthy();
    await waitFor(() => expect(client.calls.some((c) => c.url.includes("/v1/nfts"))).toBe(true));
    expect(screen.queryByTestId("item-activity")).toBeNull();
    // Neither its owners nor its offers are read under the token ID's collections-v2 decoding.
    expect(client.calls.some((c) => c.url.includes("/v1/owners") || c.url.includes("/v1/bids"))).toBe(false);
  });

  it("an Ethereum token with no catalogue item and a Polygon card for the same token ID: the related read waits", async () => {
    const { client, asked, creatorReads } = itemlessEthereumToken();
    tokenPage({ tokenId: "42", session: "web2", client, state: tokenCard("MATIC", 137, "9") });
    await waitFor(() => expect(creatorReads.length).toBeGreaterThan(0));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(asked).toEqual([]);
  });

  it("an Ethereum token with no catalogue item and an Ethereum card for it: the rail reads the card's item", async () => {
    const { client, asked } = itemlessEthereumToken();
    tokenPage({ tokenId: "42", session: "web2", client, state: tokenCard("ETHEREUM", 1, ITEM_ID) });
    await waitFor(() => expect(asked.length).toBeGreaterThan(0));
    expect(asked).toEqual(asked.map(() => ({ itemId: ITEM_ID, network: "ETHEREUM" })));
  });

  it("before the quote answers, a resale still shows MANA only", async () => {
    tokenPage({ session: "web3" });
    const panel = await screen.findByTestId("payment-panel");
    expect(panel.dataset.manaOnly).toBeDefined();
    expect(panel.textContent).not.toMatch(/Credit/);
  });

  it("the owner of a listed copy edits its price or takes it off sale (Figma owner-remove), instead of a purchase", async () => {
    tokenPage({ host: fixtureHost("web3", RESELLER) });
    const manage = await screen.findByTestId("manage-actions");
    expect(within(manage).getByTestId("owner-edit-price")).toHaveAttribute("href", `/shop/token/${COLLECTION}/${TOKEN_ID}/sell`);
    expect(within(manage).getByTestId("owner-edit-price").textContent).toBe("Edit price");
    expect(within(manage).getByTestId("owner-remove")).toHaveAttribute("href", `/shop/token/${COLLECTION}/${TOKEN_ID}/cancel`);
    expect(within(manage).getByTestId("owner-remove").textContent).toBe("Remove from sale");
    expect(within(manage).queryByTestId("owner-transfer")).toBeNull();
    expect(screen.queryByTestId("payment-panel")).toBeNull();
    expect(within(manage).getByTestId("owner-price").textContent).toMatch(/\d/);
  });

  it("the owner of a copy not on sale transfers it or resells it (Figma owner-sale)", async () => {
    const answers = catalogFixtures.defaultAnswers();
    const nfts = answers["/v1/nfts"]!;
    tokenPage({
      host: fixtureHost("web3", RESELLER),
      overrides: { "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") ? { data: [catalogFixtures.tokenNft(RESELLER, false)], total: 1 } : nfts(url)) },
    });
    const manage = await screen.findByTestId("manage-actions");
    expect(within(manage).getByTestId("owner-transfer")).toHaveAttribute("href", `/shop/token/${COLLECTION}/${TOKEN_ID}/transfer`);
    expect(within(manage).getByTestId("owner-resell")).toHaveAttribute("href", `/shop/token/${COLLECTION}/${TOKEN_ID}/sell`);
    expect(within(manage).getByTestId("owner-resell").textContent).toBe("Resell item");
    expect(within(manage).queryByTestId("owner-remove")).toBeNull();
  });

  describe("a web2 owner (an email account), holding no MANA", () => {
    const owned = (onSale: boolean, chain: { chainId: number; network: string; category?: string } = { chainId: 137, network: "MATIC" }) => {
      const nfts = catalogFixtures.defaultAnswers()["/v1/nfts"]!;
      const row = catalogFixtures.tokenNft(RESELLER, onSale);
      return { "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") ? { data: [{ ...row, nft: { ...row.nft, ...chain } }], total: 1 } : nfts(url)) };
    };

    it("transfers a Polygon copy through the relay, but neither resells it nor manages its bids: selling stays web3", async () => {
      tokenPage({ session: "web2", host: fixtureHost("web2", RESELLER), overrides: owned(false) });
      const manage = await screen.findByTestId("manage-actions");
      expect(within(manage).getByTestId("owner-transfer")).toHaveAttribute("href", `/shop/token/${COLLECTION}/${TOKEN_ID}/transfer`);
      expect(within(manage).queryByTestId("owner-resell")).toBeNull();
      expect(within(manage).queryByText("Bids")).toBeNull();
      expect(screen.queryByTestId("payment-panel")).toBeNull();
    });

    it("sees a listed copy's price, without editing it or taking it off sale", async () => {
      tokenPage({ session: "web2", host: fixtureHost("web2", RESELLER), overrides: owned(true) });
      const manage = await screen.findByTestId("manage-actions");
      expect(within(manage).getByTestId("owner-price").textContent).toMatch(/\d/);
      expect(within(manage).queryByTestId("owner-edit-price")).toBeNull();
      expect(within(manage).queryByTestId("owner-remove")).toBeNull();
    });

    it("a Polygon token that isn't a wearable or an emote has no relayed transfer, so it shows no Transfer", async () => {
      tokenPage({ session: "web2", host: fixtureHost("web2", RESELLER), overrides: owned(false, { chainId: 137, network: "MATIC", category: "ens" }) });
      const manage = await screen.findByTestId("manage-actions");
      await waitFor(() => expect(within(manage).queryByTestId("owner-transfer")).toBeNull());
      expect(manage.textContent).toContain("You own this");
    });

    it("an Ethereum copy needs a web3 wallet to move, so the page only says it is theirs", async () => {
      tokenPage({ session: "web2", host: fixtureHost("web2", RESELLER), overrides: owned(false, { chainId: 1, network: "ETHEREUM" }) });
      const manage = await screen.findByTestId("manage-actions");
      await waitFor(() => expect(within(manage).queryByTestId("owner-transfer")).toBeNull());
      expect(within(manage).queryByTestId("owner-resell")).toBeNull();
      expect(manage.textContent).toContain("You own this");
    });
  });
});

describe("a LAND token", () => {
  beforeEach(() => marketplaceOn());
  const PARCEL = {
    nft: {
      id: `${BOOK.land}-${TOKEN_ID}`,
      activeOrderId: "order-1",
      category: "parcel",
      chainId: 1,
      contractAddress: BOOK.land,
      createdAt: 0,
      data: { parcel: { x: "12", y: "-4", description: null, estate: null } },
      image: "",
      issuedId: null,
      itemId: null,
      name: "Parcel 12,-4",
      network: "ETHEREUM",
      openRentalId: null,
      owner: RESELLER,
      tokenId: TOKEN_ID,
      soldAt: 0,
      updatedAt: 0,
      url: "",
    },
    order: { id: "order-1", marketplaceAddress: "0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539", contractAddress: BOOK.land, tokenId: TOKEN_ID, owner: RESELLER, buyer: null, price: "4000000000000000000000", status: "open", expiresAt: 1_900_000_000_000, createdAt: 1_780_000_000_000, updatedAt: 1_780_000_000_000, network: "ETHEREUM", chainId: 1, issuedId: null, tradeId: null },
    rental: null,
  };

  it("shows the LAND sections and MANA only, with no credit wording, to a web3 session", async () => {
    const nfts = (url: URL) => (url.searchParams.get("owner") && url.searchParams.get("owner") !== RESELLER ? { data: [], total: 0 } : { data: [PARCEL], total: 1 });
    const client = catalogClient("ok", { "/v1/nfts": nfts, "/v1/items": { data: [], total: 0 }, "/v3/catalog/unified": { data: [], total: 0 } });
    render(
      <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${BOOK.land}/${TOKEN_ID}`} session="web3" client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
        <ItemDetailRoute />
      </ShopHarness>,
    );
    expect(await screen.findByRole("heading", { level: 1, name: "Parcel 12,-4" })).toBeTruthy();
    expect(await screen.findByTestId("land-branch")).toBeTruthy();
    const panel = await screen.findByTestId("payment-panel");
    expect(within(panel).getByTestId("price-network")).toHaveAttribute("data-network", "ethereum");
    expect(panel.textContent).not.toMatch(/Credit/);
    expect(screen.queryByTestId("item-activity")).toBeNull();
  });

  it("shows a LAND registry token's skeleton in the LAND page's layout while the token is on its way", async () => {
    const client = catalogClient("ok", { "/v1/nfts": new Promise(() => {}), "/v1/items": { data: [], total: 0 }, "/v3/catalog/unified": { data: [], total: 0 } });
    render(
      <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${landNetwork(1).land}/${TOKEN_ID}`} session="web3" client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
        <ItemDetailRoute />
      </ShopHarness>,
    );
    const page = await screen.findByTestId("land-branch");
    expect(page).toHaveAttribute("data-state", "loading");
    expect(await screen.findByTestId("land-preview-skeleton")).toBeInTheDocument();
  });

  it("a web2 session sees the LAND page, which anyone may browse, but nothing to buy or bid on: LAND is Ethereum, web3 only", async () => {
    const nfts = (url: URL) => (url.searchParams.get("owner") && url.searchParams.get("owner") !== RESELLER ? { data: [], total: 0 } : { data: [PARCEL], total: 1 });
    const client = catalogClient("ok", { "/v1/nfts": nfts, "/v1/items": { data: [], total: 0 }, "/v3/catalog/unified": { data: [], total: 0 }, "/v1/bids": { results: [], total: 0 }, "/v1/rentals-listings": { data: [], total: 0 } });
    render(
      <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${BOOK.land}/${TOKEN_ID}`} session="web2" client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
        <ItemDetailRoute />
      </ShopHarness>,
    );
    expect(await screen.findByRole("heading", { level: 1, name: "Parcel 12,-4" })).toBeTruthy();
    expect(await screen.findByTestId("land-branch")).toBeInTheDocument();
    expect(screen.queryByTestId("payment-panel")).toBeNull();
    expect(screen.queryByTestId("make-offer")).toBeNull();
    // Nor the offers tab's invitation to make one.
    await waitFor(() => expect(screen.queryByTestId("land-activity")).toBeInTheDocument());
    expect(screen.queryByRole("link", { name: "Make an offer" })).toBeNull();
  });
});

describe("a LAND legacy order, bought from its token page", () => {
  beforeEach(() => marketplaceOn());
  const ORDER = { id: "order-1", marketplaceAddress: LEGACY_MARKETPLACE[CHAIN.ETHEREUM]!.address, contractAddress: BOOK.land, tokenId: TOKEN_ID, owner: RESELLER, buyer: null, price: "4000000000000000000000", status: "open", expiresAt: 1_900_000_000_000, createdAt: 1_780_000_000_000, updatedAt: 1_780_000_000_000, network: "ETHEREUM", chainId: 1, issuedId: null, tradeId: null };
  const PARCEL_ROW = {
    nft: { id: `${BOOK.land}-${TOKEN_ID}`, activeOrderId: "order-1", category: "parcel", chainId: 1, contractAddress: BOOK.land, createdAt: 0, data: { parcel: { x: "12", y: "-4", description: null, estate: null } }, image: "", issuedId: null, itemId: null, name: "Parcel 12,-4", network: "ETHEREUM", openRentalId: null, owner: RESELLER, tokenId: TOKEN_ID, soldAt: 0, updatedAt: 0, url: "" },
    order: ORDER,
    rental: null,
  };

  it("web3: approves the legacy marketplace for the order's exact MANA, then executes the order; never the cart", async () => {
    const wallet = fakeWallet({ chainId: 1 });
    const restore = fakeChain({ contracts: { [manaToken(CHAIN.ETHEREUM).address]: { abi: ERC20_ABI, answer: () => 0n } } });
    try {
      const nfts = (url: URL) => (url.searchParams.get("owner") && url.searchParams.get("owner") !== RESELLER ? { data: [], total: 0 } : { data: [PARCEL_ROW], total: 1 });
      const client = catalogClient("ok", { "/v1/nfts": nfts, "/v1/items": { data: [], total: 0 }, "/v3/catalog/unified": { data: [], total: 0 } });
      const host = fixtureHost("web3", wallet.address as EvmAddress, { provider: () => wallet });
      render(
        <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${BOOK.land}/${TOKEN_ID}`} session="web3" host={host} client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
          <ItemDetailRoute />
        </ShopHarness>,
      );
      const buy = await within(await screen.findByTestId("land-sale-box")).findByRole("button", { name: /buy/i });
      await waitFor(() => expect(buy).toBeEnabled());
      fireEvent.click(buy);
      const dialog = await screen.findByTestId("legacy-order-buy");
      expect(within(dialog).getByTestId("order-price")).toHaveTextContent("4,000 MANA");
      expect(dialog.textContent).not.toMatch(/Credit/);
      const confirm = within(dialog).getByTestId("order-buy");
      await waitFor(() => expect(confirm).toBeEnabled());
      await act(async () => fireEvent.click(confirm));
      // The success screen (its title and the status region both say so).
      expect(await within(dialog).findByTestId("order-complete")).toBeTruthy();
      const calls = wallet.sent.map((tx) => [tx.to.toLowerCase(), decodeFunctionData({ abi: [...ERC20_ABI, ...LEGACY_MARKETPLACE_ABI], data: tx.data as Hex })]);
      expect(calls.map(([to, d]) => [to, (d as { functionName: string }).functionName])).toEqual([
        [manaToken(CHAIN.ETHEREUM).address.toLowerCase(), "approve"],
        [LEGACY_MARKETPLACE[CHAIN.ETHEREUM]!.address.toLowerCase(), "executeOrder"],
      ]);
      expect((calls[0]![1] as { args: readonly unknown[] }).args[1]).toBe(4000n * 10n ** 18n);
      expect((calls[1]![1] as { args: readonly unknown[] }).args).toEqual([BOOK.land, BigInt(TOKEN_ID), 4000n * 10n ** 18n]);
      expect(shopCart.getSnapshot().lines).toEqual([]);
    } finally {
      restore();
    }
  });

  it("web3: an order dialog left open while the token's resales read lands with a trade asks for review again, and its Buy stays off", async () => {
    const wallet = fakeWallet({ chainId: 1 });
    const restore = fakeChain({ contracts: { [manaToken(CHAIN.ETHEREUM).address]: { abi: ERC20_ABI, answer: () => 0n } } });
    let releaseResales = (): void => undefined;
    const resalesHeld = new Promise<void>((r) => (releaseResales = r));
    try {
      const nfts = (url: URL) => (url.searchParams.get("owner") && url.searchParams.get("owner") !== RESELLER ? { data: [], total: 0 } : { data: [PARCEL_ROW], total: 1 });
      // A signed resale of this very token, on its chain, that the item's resales read only now answers with.
      const resale = { ...RESALE_WEARABLE, contractAddress: BOOK.land, tokenId: TOKEN_ID, itemId: "0", chainId: 1, network: "ETHEREUM", tradeId: "trade-new", category: "parcel" };
      const client = catalogClient("ok", {
        "/v1/nfts": nfts,
        "/v1/items": { data: [], total: 0 },
        "/v3/catalog/unified": async (url: URL) => {
          if (!url.searchParams.get("itemId")) return { data: [], total: 0 };
          await resalesHeld;
          return { data: [resale], total: 1 };
        },
      });
      const host = fixtureHost("web3", wallet.address as EvmAddress, { provider: () => wallet });
      render(
        <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${BOOK.land}/${TOKEN_ID}`} session="web3" host={host} client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
          <ItemDetailRoute />
        </ShopHarness>,
      );
      const buy = await screen.findByTestId("cta-buy");
      await waitFor(() => expect(buy).toBeEnabled());
      fireEvent.click(buy);
      const dialog = await screen.findByTestId("legacy-order-buy");
      const confirm = within(dialog).getByTestId("order-buy");
      await waitFor(() => expect(confirm).toBeEnabled());
      expect(within(dialog).queryByTestId("purchase-changed")).toBeNull();
      await act(async () => releaseResales());
      expect(await within(dialog).findByTestId("purchase-changed")).toHaveTextContent("This listing changed. Close and review it again.");
      expect(within(dialog).getByTestId("order-buy")).toBeDisabled();
      await act(async () => fireEvent.click(within(dialog).getByTestId("order-buy")));
      expect(wallet.sent).toEqual([]);
    } finally {
      restore();
    }
  });

  it("web3: a bought order keeps its success up, and the page reads the token again only once it closes", async () => {
    const wallet = fakeWallet({ chainId: 1 });
    const restore = fakeChain({ contracts: { [manaToken(CHAIN.ETHEREUM).address]: { abi: ERC20_ABI, answer: () => 0n } } });
    let tokenReads = 0;
    try {
      const nfts = (url: URL) => {
        if (url.searchParams.get("tokenId")) tokenReads += 1;
        return url.searchParams.get("owner") && url.searchParams.get("owner") !== RESELLER ? { data: [], total: 0 } : { data: [PARCEL_ROW], total: 1 };
      };
      const client = catalogClient("ok", { "/v1/nfts": nfts, "/v1/items": { data: [], total: 0 }, "/v3/catalog/unified": { data: [], total: 0 } });
      const host = fixtureHost("web3", wallet.address as EvmAddress, { provider: () => wallet });
      render(
        <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${BOOK.land}/${TOKEN_ID}`} session="web3" host={host} client={client} offers={fixtureOfferSource({ kind: "parcel" })}>
          <ItemDetailRoute />
        </ShopHarness>,
      );
      const buy = await within(await screen.findByTestId("land-sale-box")).findByRole("button", { name: /buy/i });
      await waitFor(() => expect(buy).toBeEnabled());
      fireEvent.click(buy);
      const dialog = await screen.findByTestId("legacy-order-buy");
      const confirm = within(dialog).getByTestId("order-buy");
      await waitFor(() => expect(confirm).toBeEnabled());
      const before = tokenReads;
      await act(async () => fireEvent.click(confirm));
      // The success screen (its title and the status region both say so).
      expect(await within(dialog).findByTestId("order-complete")).toBeTruthy();
      // Not read under the success: the read drops the token until it answers, and would take the dialog with it.
      // A whole task later (the page's reads answer as promises), still none.
      await act(() => new Promise((resolve) => setTimeout(resolve, 0)));
      expect(tokenReads).toBe(before);
      expect(screen.getByTestId("legacy-order-buy")).toBeTruthy();

      fireEvent.click(within(dialog).getByRole("button", { name: "Continue shopping" }));
      await waitFor(() => expect(tokenReads).toBeGreaterThan(before));
      expect(screen.queryByTestId("legacy-order-buy")).toBeNull();
    } finally {
      restore();
    }
  });
});

describe("the seed a card passes", () => {
  it("renders the passed item at once and pins identity to the route", async () => {
    await act(async () => {
      itemPage({ offers: { kind: "creatorOrder" } });
    });
    expect(document.querySelector<HTMLElement>(".shop-pdp[data-route]")!.dataset.route).toBe("item");
  });
});

describe("latest sales and owners", () => {
  beforeEach(() => marketplaceOn());
  const BUYER = "0x00000000000000000000000000000000000000b1";
  const sale = (n: number) => ({
    id: `sale-${n}`,
    itemId: ITEM_ID,
    contractAddress: COLLECTION,
    buyer: BUYER,
    chainId: 137,
    network: "MATIC",
    price: "2500000000000000000",
    seller: RESELLER,
    timestamp: Date.now() - 30 * 86_400_000,
    tokenId: TOKEN_ID,
    txHash: `0x${n}`,
    type: n === 0 ? "mint" : "order",
  });
  const owner = (n: number) => ({ issuedId: String(n + 1), ownerId: BUYER, tokenId: String(1000 + n) });

  function answers(seen: { sales: URL[]; owners: URL[] }, totals = { sales: 2, owners: 2 }): CatalogAnswers {
    return {
      "/v1/sales": (url: URL) => {
        seen.sales.push(url);
        const skip = Number(url.searchParams.get("skip") ?? 0);
        const rows = Array.from({ length: Math.max(0, Math.min(5, totals.sales - skip)) }, (_, i) => sale(skip + i));
        return { data: rows, total: totals.sales };
      },
      "/v1/owners": (url: URL) => {
        seen.owners.push(url);
        return { data: Array.from({ length: Math.min(5, totals.owners) }, (_, i) => owner(i)), total: totals.owners };
      },
    };
  }

  it("the item route lists the item's owners by issue number and the sales of all its tokens", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: answers(seen) });
    // Figma pdp-activity, Owners: read once the tab is picked, by issue number, each row to its copy's page.
    const activity = await screen.findByTestId("item-activity");
    expect(seen.owners).toHaveLength(0);
    fireEvent.click(within(activity).getByRole("tab", { name: "Owners" }));
    const owners = await within(activity).findAllByTestId("activity-owner");
    expect(owners).toHaveLength(2);
    expect(within(activity).getByText("Showing 1-2 of 2")).toBeTruthy();
    expect(within(owners[0]!).getByRole("link", { name: /^View copy/ }).getAttribute("href")).toBe(`/shop/token/${COLLECTION}/1000`);
    expect(seen.owners[0]!.searchParams.get("itemId")).toBe(ITEM_ID);
    expect(seen.owners[0]!.searchParams.get("sortBy")).toBe("issuedId");
    expect(seen.owners[0]!.searchParams.get("orderDirection")).toBe("asc");

    const sales = await screen.findByTestId("latest-sales");
    const rows = within(sales).getAllByTestId("sale-row");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("Mint");
    expect(rows[1]).toHaveTextContent("Listing");
    expect(rows[1]).toHaveTextContent("2.5");
    expect(within(rows[1]!).getAllByRole("link")[1]!.getAttribute("href")).toBe(`/shop/accounts/${BUYER}`);
    expect(seen.sales[0]!.searchParams.get("itemId")).toBe(ITEM_ID);
    expect(seen.sales[0]!.searchParams.get("tokenId")).toBeNull();
  });

  it("a web2 account holding no MANA, or a signed-out visitor, sees the owners and the sales, but no listings or offers to act on", async () => {
    for (const session of ["web2", "signedOut"] as const) {
      const seen = { sales: [] as URL[], owners: [] as URL[] };
      const view = itemPage({ session, overrides: answers(seen) });
      const activity = await screen.findByTestId("item-activity");
      expect(within(activity).getAllByRole("tab").map((t) => t.textContent)).toEqual(["Owners"]);
      expect(within(activity).getByRole("tab", { name: "Owners" })).toHaveAttribute("aria-selected", "true");
      expect(await within(activity).findAllByTestId("activity-owner")).toHaveLength(2);
      expect(within(await screen.findByTestId("latest-sales")).getAllByTestId("sale-row")).toHaveLength(2);
      view.unmount();
      invalidateShopQueries();
    }
  });

  it("a session that can trade sees Listings, Owners and Offers", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: answers(seen) });
    const activity = await screen.findByTestId("item-activity");
    expect(within(activity).getAllByRole("tab").map((t) => t.textContent)).toEqual(["Listings", "Owners", "Offers"]);
  });

  it("the offers tab says there are none yet and links to making one on the item", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: { ...answers(seen), "/v1/bids": () => ({ results: [], total: 0 }) } });
    const activity = await screen.findByTestId("item-activity");
    fireEvent.click(within(activity).getByRole("tab", { name: "Offers" }));
    expect(await within(activity).findByText("There are no offers yet")).toBeTruthy();
    expect(within(activity).getByText("Be the first one to make an offer for this item.")).toBeTruthy();
    expect(within(activity).getByTestId("activity-make-offer")).toHaveAttribute("href", `/shop/item/${COLLECTION}/${ITEM_ID}/bid`);
  });

  it("the token route lists that token's sales only, and no owners table", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    tokenPage({ client: catalogClient("ok", answers(seen)) });
    expect(await screen.findByTestId("latest-sales")).toBeTruthy();
    expect(seen.sales[0]!.searchParams.get("tokenId")).toBe(TOKEN_ID);
    expect(seen.sales[0]!.searchParams.get("itemId")).toBeNull();
    // The activity opens on Listings: the owners are not read until their tab is picked.
    expect(within(await screen.findByTestId("item-activity")).getByRole("tab", { name: "Listings" })).toHaveAttribute("aria-selected", "true");
    expect(seen.owners).toHaveLength(0);
  });

  it("pages the sales five at a time", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: answers(seen, { sales: 7, owners: 1 }) });
    const sales = await screen.findByTestId("latest-sales");
    expect(within(sales).getAllByTestId("sale-row")).toHaveLength(5);
    expect(within(sales).getByRole("button", { name: "1" }).getAttribute("aria-current")).toBe("page");
    fireEvent.click(within(sales).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(within(screen.getByTestId("latest-sales")).getAllByTestId("sale-row")).toHaveLength(2));
    expect(seen.sales.at(-1)!.searchParams.get("skip")).toBe("5");
    expect(seen.sales.at(-1)!.searchParams.get("first")).toBe("5");
  });

  it("the token route shows no sales until its token is known (LAND and the chain come from it)", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    const client = catalogClient("ok", { ...answers(seen), "/v1/nfts": { data: [], total: 0 } });
    tokenPage({ client });
    await waitFor(() => expect(client.calls.some((c) => c.url.includes("/v1/nfts"))).toBe(true));
    await act(async () => {});
    expect(screen.queryByTestId("latest-sales")).toBeNull();
    expect(seen.sales).toHaveLength(0);
  });

  it("pages the owners and goes back with Previous", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: answers(seen, { sales: 0, owners: 7 }) });
    const activity = await screen.findByTestId("item-activity");
    fireEvent.click(within(activity).getByRole("tab", { name: "Owners" }));
    fireEvent.click(await within(activity).findByRole("button", { name: "Next page" }));
    await waitFor(() => expect(seen.owners.at(-1)!.searchParams.get("skip")).toBe("5"));
    fireEvent.click(within(screen.getByTestId("item-activity")).getByRole("button", { name: "Previous page" }));
    await waitFor(() => expect(within(screen.getByTestId("item-activity")).getByRole("button", { name: "1" }).getAttribute("aria-current")).toBe("page"));
  });

  it("keeps the pager when a later page comes back empty, so the first page is still reachable", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    const overrides = answers(seen, { sales: 7, owners: 0 });
    const real = overrides["/v1/sales"] as (url: URL) => { data: unknown[]; total: number };
    overrides["/v1/sales"] = (url: URL) => (url.searchParams.get("skip") === "5" ? { data: [], total: 7 } : real(url));
    itemPage({ overrides });
    const sales = await screen.findByTestId("latest-sales");
    fireEvent.click(within(sales).getByRole("button", { name: "Next" }));
    await waitFor(() => expect(within(screen.getByTestId("latest-sales")).queryAllByTestId("sale-row")).toHaveLength(0));
    fireEvent.click(within(screen.getByTestId("latest-sales")).getByRole("button", { name: "Previous" }));
    await waitFor(() => expect(within(screen.getByTestId("latest-sales")).getAllByTestId("sale-row")).toHaveLength(5));
  });

  it("prices each sale in its own chain's MANA", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: { ...answers(seen), "/v1/sales": () => ({ data: [{ ...sale(1), chainId: 1, network: "ETHEREUM" }, sale(2)], total: 2 }) } });
    const rows = within(await screen.findByTestId("latest-sales")).getAllByTestId("sale-row");
    const ethereum = render(<GeneralMana />).container.firstElementChild!;
    const polygon = render(<GeneralPolygonMana />).container.firstElementChild!;
    // The price's MANA mark is the row's last icon (a phone card draws an arrow between the two accounts first).
    const mark = (row: HTMLElement) => Array.from(row.querySelectorAll("svg")).at(-1)?.innerHTML;
    expect(mark(rows[0]!)).toBe(ethereum.innerHTML);
    expect(mark(rows[1]!)).toBe(polygon.innerHTML);
  });

  it("says a later page failed, with a retry, instead of an empty table", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    const overrides = answers(seen, { sales: 7, owners: 0 });
    const real = overrides["/v1/sales"] as (url: URL) => unknown;
    let fail = true;
    overrides["/v1/sales"] = (url: URL) => {
      if (url.searchParams.get("skip") === "5" && fail) throw new Error("upstream down");
      return real(url);
    };
    itemPage({ overrides });
    fireEvent.click(within(await screen.findByTestId("latest-sales")).getByRole("button", { name: "Next" }));
    const error = await screen.findByTestId("history-error");
    fail = false;
    fireEvent.click(within(error).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(within(screen.getByTestId("latest-sales")).getAllByTestId("sale-row")).toHaveLength(2));
    expect(screen.queryByTestId("history-error")).toBeNull();
  });

  it("Owners says a page failed, with a retry, over the rows kept from the page before", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    const overrides = answers(seen, { sales: 0, owners: 7 });
    const real = overrides["/v1/owners"] as (url: URL) => unknown;
    let fail = true;
    overrides["/v1/owners"] = (url: URL) => {
      if (url.searchParams.get("skip") === "5" && fail) throw new Error("owners down");
      return real(url);
    };
    itemPage({ overrides });
    const activity = await screen.findByTestId("item-activity");
    fireEvent.click(within(activity).getByRole("tab", { name: "Owners" }));
    expect(await within(activity).findAllByTestId("activity-owner")).not.toHaveLength(0);
    fireEvent.click(within(activity).getByRole("button", { name: "Next page" }));
    const alert = await within(activity).findByRole("alert");
    expect(alert.textContent).toContain("This page could not be loaded.");
    // The failed page's read keeps no rows from the page before (useShopQuery keeps them only while loading).
    expect(within(activity).queryAllByTestId("activity-owner")).toHaveLength(0);
    fail = false;
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(within(activity).queryByRole("alert")).toBeNull());
    expect(within(activity).getByText("Showing 6-7 of 7")).toBeTruthy();
  });

  it("shows no sales section while there are no sales, and says so in the activity's owners tab", async () => {
    const seen = { sales: [] as URL[], owners: [] as URL[] };
    itemPage({ overrides: answers(seen, { sales: 0, owners: 0 }) });
    expect(await screen.findByRole("heading", { level: 1, name: "Nacho Hat" })).toBeTruthy();
    await waitFor(() => expect(seen.sales.length).toBeGreaterThan(0));
    expect(screen.queryByTestId("latest-sales")).toBeNull();
    fireEvent.click(within(screen.getByTestId("item-activity")).getByRole("tab", { name: "Owners" }));
    expect(await screen.findByText("No one owns this item yet.")).toBeTruthy();
  });
});

describe("the purchase is bound to the displayed listing's network", () => {
  /** An offer source that answers every query for its own asset, and records what was quoted. */
  function quoting() {
    const quoted: AssetId[] = [];
    const source: OfferSource = async (queries, session) => {
      quoted.push(...queries.map((q) => q.asset));
      return Object.fromEntries(queries.map((q) => [q.key, { ...storeMint(session), asset: q.asset }]));
    };
    return { quoted, source };
  }

  /** The cart page and an item or token route, rendered over `client` with `source` quoting. */
  function purchasePage(entry: string | { pathname: string; state?: unknown }, client: ShopClient, source: OfferSource) {
    return render(
      <ShopHarness path="/shop/*" entry={entry} session="web3" offers={source} client={client}>
        <Routes>
          <Route path="item/:contractAddress/:itemId" element={<ItemDetailRoute />} />
          <Route path="token/:contractAddress/:tokenId" element={<ItemDetailRoute />} />
          <Route path="cart" element={<output data-testid="cart-page" />} />
        </Routes>
      </ShopHarness>,
    );
  }

  it("a Polygon store mint whose metadata read finds its Ethereum twin (same address, same item ID): the page shows the listing, and the quote, the cart line, the live store, the purchase target and the MANA settlement are all on Polygon", async () => {
    const mint = catalogFixtures.STORE_EMOTE;
    const quote = offerQuote(storeMint(web3()), "mana");
    if (quote?.method !== "mana") throw new Error("the fixture offer has no MANA quote");
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      // The metadata read names no network: here it answers with the Ethereum twin.
      "/v1/items": {
        data: [{ ...ITEM_META, name: "Ethereum Twin", urn: undefined, chainId: 1, network: "ETHEREUM", data: { wearable: { ...ITEM_META.data.wearable, description: "The other network's item." } } }],
        total: 1,
      },
      // The live store rows: the Polygon store sells at the quoted price; a row for the Ethereum twin comes first.
      "/v3/catalog/unified": (url: URL) =>
        url.searchParams.get("source") === "legacy"
          ? { data: [{ ...mint, chainId: 1, network: "ETHEREUM", manaWei: "1000000000000000000" }, { ...mint, manaWei: quote.amount.toString() }], total: 2 }
          : answers["/v3/catalog/unified"]!(url),
    });
    const { quoted, source } = quoting();
    purchasePage(`/shop/item/${COLLECTION}/${mint.itemId}`, client, source);
    expect(await screen.findByRole("heading", { level: 1, name: mint.name })).toBeTruthy();
    expect(screen.queryByText("The other network's item.")).toBeNull();
    fireEvent.click(await screen.findByTestId("cta-add-to-cart"));
    await waitFor(() => expect(shopCart.getSnapshot().lines).toHaveLength(1));

    const asset = { chainId: 137, contract: COLLECTION.toLowerCase(), token: { kind: "item", itemId: mint.itemId } };
    expect(quoted.length).toBeGreaterThan(0);
    expect(quoted).toEqual(quoted.map(() => asset));
    const line = shopCart.getSnapshot().lines[0]!;
    expect(line.asset).toEqual(asset);
    expect(line.display.name).toBe(mint.name);

    const session = web3();
    const offer = { ...storeMint(session), asset: line.asset };
    expect(offerSettlementKey(offer, "mana")?.chainId).toBe(137);
    const outcome = await resolveLine({ ...line, method: "mana" }, offer, session, BOOK.buyer, liveResolvers(client));
    if (outcome.status !== "buyable") throw new Error(`not buyable: ${outcome.status} (${outcome.detail ?? ""})`);
    expect(outcome.resolved).toMatchObject({ acquisition: "store", priceWei: quote.amount.toString() });
    expect(purchaseTargetFor(outcome.resolved)).toEqual({ kind: "store", mint: { chainId: 137, item: { collection: COLLECTION.toLowerCase(), itemId: mint.itemId, priceWei: quote.amount.toString() } } });
  });

  it("an Ethereum store mint whose offer settles at Polygon's store: the quote and the cart line stay on Ethereum, and the checkout refuses it", async () => {
    // The metadata read answers item 3 with a Polygon row (chain 137); the listing is the Ethereum mint.
    const quote = offerQuote(storeMint(web3()), "mana");
    if (quote?.method !== "mana") throw new Error("the fixture offer has no MANA quote");
    const ethereumMint = { ...catalogFixtures.L1_MINT, manaWei: quote.amount.toString() };
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("source") === "legacy" ? { data: [ethereumMint], total: 1 } : answers["/v3/catalog/unified"]!(url)),
    });
    const { quoted, source } = quoting();
    purchasePage(`/shop/item/${COLLECTION}/${catalogFixtures.L1_MINT.itemId}`, client, source);
    fireEvent.click(await screen.findByTestId("cta-add-to-cart"));
    await waitFor(() => expect(shopCart.getSnapshot().lines).toHaveLength(1));

    const asset = { chainId: 1, contract: COLLECTION.toLowerCase(), token: { kind: "item", itemId: catalogFixtures.L1_MINT.itemId } };
    expect(quoted).toEqual(quoted.map(() => asset));
    const line = shopCart.getSnapshot().lines[0]!;
    expect(line.asset).toEqual(asset);

    // The fixture offer's store key is Polygon's: a contradictory answer, never sent.
    const session = web3();
    const outcome = await resolveLine({ ...line, method: "mana" }, { ...storeMint(session), asset: line.asset }, session, BOOK.buyer, liveResolvers(client));
    expect(outcome).toEqual({ status: "stale", lineId: line.id, detail: "settles elsewhere" });
  });

  it("a token whose NFT row is on Ethereum and whose card from the navigation is Polygon's same token: the heading, the preview's URN, the cart label and the quote are all the Ethereum token's", async () => {
    onTestFinished(marketplaceOn());
    const row = catalogFixtures.tokenNft();
    const ethereumUrn = `urn:decentraland:ethereum:collections-v1:${COLLECTION}:resolved-boots`;
    const ethereumToken = { ...row, nft: { ...row.nft, name: "Resolved Ethereum Boots", image: "https://example.com/resolved.png", urn: ethereumUrn, network: "ETHEREUM", chainId: 1 } };
    const polygonCard = {
      ...unifiedListingToItem(catalogFixtures.RESALE_WEARABLE, false),
      name: "Other Polygon Hat",
      thumbnail: "https://example.com/other.png",
      urn: `urn:decentraland:matic:collections-v2:${COLLECTION}:${ITEM_ID}`,
    };
    const { quoted, source } = quoting();
    const client = catalogClient("ok", {
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") && !url.searchParams.get("owner") ? { data: [ethereumToken], total: 1 } : { data: [], total: 0 }),
    });
    purchasePage({ pathname: `/shop/token/${COLLECTION}/${TOKEN_ID}`, state: { item: polygonCard } }, client, source);
    expect(await screen.findByRole("heading", { level: 1, name: /Resolved Ethereum Boots/ })).toBeTruthy();
    expect(screen.queryByText(/Other Polygon Hat/)).toBeNull();
    fireEvent.click(await screen.findByTestId("cta-add-to-cart"));
    await waitFor(() => expect(shopCart.getSnapshot().lines).toHaveLength(1));
    const line = shopCart.getSnapshot().lines[0]!;
    expect(line.display.name).toBe("Resolved Ethereum Boots");
    expect(line.display.urn).toBe(ethereumUrn);
    expect(line.display.thumbnail).toBe("https://example.com/resolved.png");
    const asset = { chainId: 1, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: TOKEN_ID } };
    expect(line.asset).toEqual(asset);
    expect(quoted).toEqual(quoted.map(() => asset));
  });

  it("a token route reads its item's resales and quotes only once the token's own read answers, by its item and on its chain", async () => {
    onTestFinished(marketplaceOn());
    let releaseToken = (): void => undefined;
    const tokenHeld = new Promise<void>((r) => (releaseToken = r));
    const row = catalogFixtures.tokenNft();
    const ethereumToken = { ...row, nft: { ...row.nft, network: "ETHEREUM", chainId: 1 } };
    const answers = defaultAnswers();
    const resaleReads: string[] = [];
    const client = catalogClient("ok", {
      "/v1/nfts": async (url: URL) => {
        if (!url.searchParams.get("tokenId") || url.searchParams.get("owner")) return { data: [], total: 0 };
        await tokenHeld;
        return { data: [ethereumToken], total: 1 };
      },
      // The item's resales (by the item the token ID shifts to): the Polygon twin's open resale of token 42.
      "/v3/catalog/unified": (url: URL) => {
        if (!url.searchParams.get("itemId")) return answers["/v3/catalog/unified"]!(url);
        resaleReads.push(url.searchParams.get("itemId")!);
        return { data: [catalogFixtures.RESALE_WEARABLE], total: 1 };
      },
    });
    const { quoted, source } = quoting();
    purchasePage(`/shop/token/${COLLECTION}/${TOKEN_ID}`, client, source);
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    // Which item's sales to read is the token row's to say: nothing is read, or quoted, before it answers.
    expect(resaleReads).toEqual([]);
    expect(quoted).toEqual([]);
    expect(screen.queryByTestId("cta-buy")).toBeNull();
    expect(screen.queryByTestId("cta-add-to-cart")).toBeNull();
    await act(async () => releaseToken());
    await waitFor(() => expect(quoted.length).toBeGreaterThan(0));
    expect(resaleReads.length).toBeGreaterThan(0);
    expect(resaleReads).toEqual(resaleReads.map(() => ethereumToken.nft.itemId));
    expect(quoted).toEqual(quoted.map(() => ({ chainId: 1, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: TOKEN_ID } })));
  });

  it("a token read's empty answer counts for its own visit only: a revisit over the cached one quotes nothing until its read answers", async () => {
    onTestFinished(marketplaceOn());
    const row = catalogFixtures.tokenNft();
    const ethereumToken = { ...row, nft: { ...row.nft, network: "ETHEREUM", chainId: 1 } };
    // The token's read: empty on the first visit; on the revisit it finds the Ethereum token, once the test releases it.
    let tokenHeld: Promise<void> | null = null;
    let releaseToken = (): void => undefined;
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v1/nfts": async (url: URL) => {
        if (!url.searchParams.get("tokenId") || url.searchParams.get("owner")) return { data: [], total: 0 };
        if (!tokenHeld) return { data: [], total: 0 };
        await tokenHeld;
        return { data: [ethereumToken], total: 1 };
      },
      // The item's resales: the Polygon copy of token 42.
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") ? { data: [catalogFixtures.RESALE_WEARABLE], total: 1 } : answers["/v3/catalog/unified"]!(url)),
    });
    const polygonToken = { chainId: 137, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: TOKEN_ID } };
    const ethereumAsset = { ...polygonToken, chainId: 1 };
    const tokenPath = `/shop/token/${COLLECTION}/${TOKEN_ID}`;
    let go: (to: string) => void = () => {};
    function Nav() {
      const navigate = useNavigate();
      go = navigate;
      return null;
    }
    const { quoted, source } = quoting();
    render(
      <ShopHarness path="/shop/*" entry={tokenPath} session="web3" offers={source} client={client}>
        <Nav />
        <Routes>
          <Route path="token/:contractAddress/:tokenId" element={<ItemDetailRoute />} />
          <Route path="cart" element={<output data-testid="cart-page" />} />
        </Routes>
      </ShopHarness>,
    );

    // Cold: the read settles empty, so the one resale of that token ID is what the page sells.
    await waitFor(() => expect(quoted.length).toBeGreaterThan(0));
    expect(quoted).toEqual(quoted.map(() => polygonToken));
    expect(await screen.findByTestId("cta-buy")).toBeTruthy();

    // Away and back: the cached empty answer is the last visit's, and the read is out again.
    act(() => go("/shop/cart"));
    expect(await screen.findByTestId("cart-page")).toBeTruthy();
    tokenHeld = new Promise<void>((r) => (releaseToken = r));
    quoted.length = 0;
    act(() => go(tokenPath));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(quoted).toEqual([]);
    expect(screen.queryByTestId("cta-buy")).toBeNull();
    await act(async () => releaseToken());
    await waitFor(() => expect(quoted.length).toBeGreaterThan(0));
    expect(quoted).toEqual(quoted.map(() => ethereumAsset));
  });

  it("a direct item link whose listing read fails shows the failed state with a retry, not \"Not for Sale\"", async () => {
    const answers = defaultAnswers();
    let failing = true;
    itemPage({
      offers: { kind: "storeMint" },
      overrides: {
        "/v3/catalog/unified": (url: URL) => {
          if (url.searchParams.get("itemId") && failing) throw new Error("the listings read failed");
          return answers["/v3/catalog/unified"]!(url);
        },
      },
    });
    const outage = await screen.findByTestId("payment-outage");
    expect(screen.queryByText("Not for Sale")).toBeNull();
    failing = false;
    fireEvent.click(within(outage).getByRole("button"));
    expect(await screen.findByTestId("cta-add-to-cart")).toBeTruthy();
  });

  it("an item page whose only listing is a resale quotes that NFT, not the item", async () => {
    onTestFinished(marketplaceOn());
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") === ITEM_ID ? { data: [catalogFixtures.RESALE_WEARABLE], total: 1 } : answers["/v3/catalog/unified"]!(url)),
    });
    const { quoted, source } = quoting();
    purchasePage(`/shop/item/${COLLECTION}/${ITEM_ID}`, client, source);
    await waitFor(() => expect(quoted.length).toBeGreaterThan(0));
    expect(quoted).toEqual(quoted.map(() => ({ chainId: 137, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: TOKEN_ID } })));
  });

  it("a failed listing read is no \"Sold out\", even with the metadata at 0 left: the failed state and its retry, and nothing to buy until it answers", async () => {
    const answers = defaultAnswers();
    let failing = true;
    itemPage({
      offers: { kind: "storeMint" },
      overrides: {
        "/v3/catalog/unified": (url: URL) => {
          if (url.searchParams.get("itemId") && failing) throw new Error("the listings read failed");
          return answers["/v3/catalog/unified"]!(url);
        },
        "/v1/items": (url: URL) => (url.searchParams.get("itemId") === ITEM_ID ? { data: [{ ...ITEM_META, available: "0" }], total: 1 } : answers["/v1/items"]!(url)),
      },
    });
    const outage = await screen.findByTestId("payment-outage");
    expect(screen.queryByText("Sold out")).toBeNull();
    expect(screen.queryByText("Not for Sale")).toBeNull();
    for (const cta of ["cta-buy", "cta-buy-now", "cta-add-to-cart"]) {
      const button = screen.queryByTestId(cta);
      if (button) expect(button).toBeDisabled();
    }
    failing = false;
    fireEvent.click(within(outage).getByRole("button"));
    expect(await screen.findByTestId("cta-add-to-cart")).toBeTruthy();
  });

  it("an Ethereum collections-v1 token's signed resale is found under its own item, never the one its ID would shift to", async () => {
    onTestFinished(marketplaceOn());
    // Token 42 of item 7 on Ethereum: its ID would shift to item 0.
    const row = catalogFixtures.tokenNft();
    const ethereumToken = { ...row, nft: { ...row.nft, id: `${COLLECTION}-42`, tokenId: "42", issuedId: "42", itemId: ITEM_ID, network: "ETHEREUM", chainId: 1 }, order: null };
    const resale = { ...RESALE_WEARABLE, tokenId: "42", chainId: 1, network: "ETHEREUM", tradeId: "trade-ethereum-42" };
    const asked: string[] = [];
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") === "42" && !url.searchParams.get("owner") ? { data: [ethereumToken], total: 1 } : { data: [], total: 0 }),
      "/v3/catalog/unified": (url: URL) => {
        const itemId = url.searchParams.get("itemId");
        if (!itemId) return answers["/v3/catalog/unified"]!(url);
        asked.push(itemId);
        return itemId === ITEM_ID ? { data: [resale], total: 1 } : { data: [], total: 0 };
      },
    });
    const { quoted, source } = quoting();
    purchasePage(`/shop/token/${COLLECTION}/42`, client, source);
    expect(await screen.findByTestId("cta-buy")).toBeTruthy();
    expect(asked).toContain(ITEM_ID);
    expect(asked).not.toContain("0");
    expect(quoted.length).toBeGreaterThan(0);
    expect(quoted).toEqual(quoted.map(() => ({ chainId: 1, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: "42" } })));
  });

  it("a direct item link whose listing read fails and whose metadata answers empty shows the failed read and its retry, not a missing item", async () => {
    const answers = defaultAnswers();
    let failing = true;
    itemPage({
      offers: { kind: "storeMint" },
      overrides: {
        "/v3/catalog/unified": (url: URL) => {
          if (url.searchParams.get("itemId") && failing) throw new Error("the listings read failed");
          return answers["/v3/catalog/unified"]!(url);
        },
        "/v1/items": (url: URL) => (url.searchParams.get("itemId") ? { data: [], total: 0 } : answers["/v1/items"]!(url)),
      },
    });
    const failed = await screen.findByTestId("item-error");
    expect(screen.queryByTestId("item-not-found")).toBeNull();
    failing = false;
    fireEvent.click(within(failed).getByRole("button"));
    expect(await screen.findByRole("heading", { level: 1 })).toBeTruthy();
    expect(screen.queryByTestId("item-not-found")).toBeNull();
  });

  it("a token on Ethereum whose item's resales list the Polygon twin's copy of the same token ID: the page sells the Ethereum token", async () => {
    onTestFinished(marketplaceOn());
    const row = catalogFixtures.tokenNft();
    const ethereumToken = { ...row, nft: { ...row.nft, network: "ETHEREUM", chainId: 1 } };
    const { quoted, source } = quoting();
    const answers = defaultAnswers();
    const client = catalogClient("ok", {
      "/v1/nfts": (url: URL) => (url.searchParams.get("tokenId") && !url.searchParams.get("owner") ? { data: [ethereumToken], total: 1 } : { data: [], total: 0 }),
      // The item's resales (by the item the token ID shifts to): the Polygon twin's open resale of token 42.
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") ? { data: [RESALE_WEARABLE], total: 1 } : answers["/v3/catalog/unified"]!(url)),
    });
    render(
      <ShopHarness path="/shop/token/:contractAddress/:tokenId" entry={`/shop/token/${COLLECTION}/${TOKEN_ID}`} session="web3" offers={source} client={client}>
        <ItemDetailRoute />
      </ShopHarness>,
    );
    expect(await screen.findByTestId("cta-buy")).toBeTruthy();
    expect(screen.queryByTestId("purchase-refused")).toBeNull();
    expect(quoted.length).toBeGreaterThan(0);
    expect(quoted).toEqual(quoted.map(() => ({ chainId: 1, contract: COLLECTION.toLowerCase(), token: { kind: "token", tokenId: TOKEN_ID } })));
  });

  it("a listing the Shop can't name a sale for (here, on an unsupported chain): the page refuses to sell, and says so", async () => {
    const answers = defaultAnswers();
    const { quoted, source } = quoting();
    const client = catalogClient("ok", {
      "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") === ITEM_ID ? { data: [{ ...catalogFixtures.PRIMARY_WEARABLE, chainId: 56 }], total: 1 } : answers["/v3/catalog/unified"]!(url)),
    });
    render(
      <ShopHarness path="/shop/item/:contractAddress/:itemId" entry={`/shop/item/${COLLECTION}/${ITEM_ID}`} session="web3" offers={source} client={client}>
        <ItemDetailRoute />
      </ShopHarness>,
    );
    expect(await screen.findByTestId("purchase-refused")).toHaveTextContent("This listing can't be bought right now.");
    expect(screen.queryByTestId("cta-buy-now")).toBeNull();
    expect(screen.queryByTestId("cta-add-to-cart")).toBeNull();
    expect(quoted).toEqual([]);
  });

  /** A card's item for item 7, on sale, as the navigation hands it over. */
  const seededCard = () => ({ item: unifiedListingToItem(catalogFixtures.PRIMARY_WEARABLE, false) });

  it("a card seeded on sale whose listing read finds no row: the page says it's not for sale rather than waiting forever", async () => {
    const answers = defaultAnswers();
    itemPage({
      offers: { kind: "storeMint" },
      state: seededCard(),
      overrides: { "/v3/catalog/unified": (url: URL) => (url.searchParams.get("itemId") ? { data: [], total: 0 } : answers["/v3/catalog/unified"]!(url)) },
    });
    expect(await screen.findByText("Not for Sale")).toBeTruthy();
    expect(screen.queryByTestId("payment-loading")).toBeNull();
  });

  it("a card seeded on sale whose listing read fails: the panel says so, and its retry reads the listing again", async () => {
    const answers = defaultAnswers();
    let failing = true;
    itemPage({
      offers: { kind: "storeMint" },
      state: seededCard(),
      overrides: {
        "/v3/catalog/unified": (url: URL) => {
          if (url.searchParams.get("itemId") && failing) throw new Error("the listings read failed");
          return answers["/v3/catalog/unified"]!(url);
        },
      },
    });
    const outage = await screen.findByTestId("payment-outage");
    expect(screen.queryByTestId("payment-loading")).toBeNull();
    failing = false;
    fireEvent.click(within(outage).getByRole("button"));
    expect(await screen.findByTestId("cta-add-to-cart")).toBeTruthy();
  });
});
