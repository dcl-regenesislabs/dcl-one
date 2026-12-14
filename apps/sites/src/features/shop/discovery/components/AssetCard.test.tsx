// @vitest-environment jsdom
import "../../test-setup";
// The product card's own parts: the rarity flap, the creator line while its profile loads and when its
// picture fails, the sale price with what a screen reader hears, and which row the cart button replaces.

import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { createRoutesStub } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { shopCartDrawer } from "@shop/cart/drawer";
import { shopCart, ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import { catalogRow, CREATOR, fixtureHost, PRIMARY_WEARABLE, ShopHarness, type SessionKind } from "../fixtures";
import { toCatalogItem, type CatalogItem } from "@shop/discovery/lib/catalogItem";
import { rarityCardPalette, rarityColor } from "@shop/discovery/lib/rarity";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import AssetCard, { CardCreator } from "./AssetCard";
import CategoryFlap from "./CategoryFlap";

const FACE = "https://profile-images.example/face.png";

function profileAnswer(picture: boolean) {
  return {
    avatars: [{ ethAddress: CREATOR, userId: CREATOR, name: "nacho", hasClaimedName: true, avatar: picture ? { snapshots: { face256: FACE, body: FACE } } : {} }],
  };
}

let profiles: (() => unknown) | null = null;
beforeEach(() => {
  profiles = null;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input instanceof Request ? input.url : input);
      if (url.includes("/shop-api/v1/profiles/faces") && profiles) return new Response(JSON.stringify([profiles()]), { status: 200, headers: { "content-type": "application/json" } });
      return new Response("[]", { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  invalidateShopQueries();
});
afterEach(() => vi.unstubAllGlobals());

const item = (over: Partial<CatalogItem> = {}): CatalogItem => ({ ...toCatalogItem(catalogRow(PRIMARY_WEARABLE)), ...over });

function card(it: CatalogItem, session: SessionKind = "signedOut", props: Partial<Parameters<typeof AssetCard>[0]> = {}) {
  return render(
    <ShopHarness path="*" entry="/shop/items" session={session}>
      <AssetCard item={it} {...props} />
    </ShopHarness>,
  );
}

/** Lets the batched profile read land inside act. */
const settle = () => act(async () => new Promise((r) => setTimeout(r, 120)));

/**
 * VIEW and the round arrow, as upstream's ViewCtaLink and ViewRoundLink: links to the detail page (so VIEW
 * takes the cart button's hover), hidden from assistive tech and out of the tab order, which the card's
 * overlay link already covers.
 */
function expectViewLinks() {
  const detail = screen.getByTestId("card-link").getAttribute("href");
  expect(detail).toBeTruthy();
  expect(screen.getByTestId("card-view")).toHaveTextContent("View");
  for (const id of ["card-view", "card-view-round"]) {
    const el = screen.getByTestId(id);
    expect(el.tagName).toBe("A");
    expect(el).toHaveAttribute("href", detail);
    expect(el).toHaveAttribute("aria-hidden", "true");
    expect(el).toHaveAttribute("tabindex", "-1");
  }
}

describe("rarityCardPalette", () => {
  it("gives a rarity its tile, flap and label colours, and anything else the neutral tile", () => {
    const epic = rarityCardPalette("Epic");
    expect(epic.flap).toBe(rarityColor("epic"));
    expect(epic.label).toBe("#438fff");
    expect(epic.labelBg).toBe("rgba(67, 143, 255, 0.2)");
    expect(epic.background).toMatch(/^radial-gradient\(ellipse 135.5% 135.5% at 50% 50%/);
    for (const none of [null, undefined, "", "legendaryish"]) {
      expect(rarityCardPalette(none)).toEqual({ flap: "#a09ba8", stroke: "#a09ba8", label: "#cfcdd4", labelBg: "rgba(236, 235, 237, 0.2)", background: "#ecebed" });
    }
  });
});

describe("CategoryFlap", () => {
  it("is drawn in the rarity's colour with the category's glyph, and hidden from assistive tech", () => {
    render(<CategoryFlap item={{ category: "wearable", wearableCategory: "hat", rarity: "epic" }} />);
    const flap = screen.getByTestId("category-flap");
    expect(flap.style.getPropertyValue("--flap-color")).toBe(rarityColor("epic"));
    expect(flap).toHaveAttribute("aria-hidden", "true");
    expect(screen.getByTestId("category-flap-icon")).toBeTruthy();
  });
});

describe("the card's creator line", () => {
  it("stays blank while the profile loads, then shows the avatar and the name, read as by its creator", async () => {
    profiles = () => profileAnswer(true);
    render(
      <ShopHarness>
        <CardCreator address={CREATOR} />
      </ShopHarness>,
    );
    expect(screen.queryByTestId("creator")).toBeNull();
    await settle();
    expect(screen.getByTestId("creator-display")).toHaveTextContent("Nacho");
    expect(screen.getByTestId("creator-ava").getAttribute("src")).toBeTruthy();
    expect(within(screen.getByTestId("creator-name")).getByText("By Nacho")).toBeTruthy();
  });

  it("falls back to the coloured initial when the picture fails", async () => {
    profiles = () => profileAnswer(true);
    render(
      <ShopHarness>
        <CardCreator address={CREATOR} />
      </ShopHarness>,
    );
    await settle();
    fireEvent.error(screen.getByTestId("creator-ava"));
    expect(screen.queryByTestId("creator-ava")).toBeNull();
    expect(screen.getByTestId("creator-ava-letter")).toHaveTextContent("N");
  });

  it("shows the short address for an empty profile the feed carries, and asks for none", async () => {
    profiles = () => profileAnswer(true);
    card(item({ creatorProfile: { name: "", face: null, claimed: false } }));
    expect(screen.getByTestId("creator-display")).toHaveTextContent(`${CREATOR.slice(0, 6)}…${CREATOR.slice(-4)}`);
    expect(screen.queryByTestId("creator-ava")).toBeNull();
    await settle();
    expect(vi.mocked(fetch).mock.calls.some(([input]) => String(input).includes("/shop-api/v1/profiles/faces"))).toBe(false);
  });

  it("paints a profile the feed carries at once and asks for none", async () => {
    profiles = () => profileAnswer(true);
    card(item({ creatorProfile: { name: "nacho", face: FACE, claimed: true } }));
    expect(screen.getByTestId("creator-display")).toHaveTextContent("Nacho");
    expect(screen.getByTestId("creator-ava").getAttribute("src")).toBe(FACE);
    await settle();
    expect(vi.mocked(fetch).mock.calls.some(([input]) => String(input).includes("/shop-api/v1/profiles/faces"))).toBe(false);
  });

  it("shows a name it is given at once, without waiting for the profile", () => {
    render(
      <ShopHarness>
        <CardCreator address={CREATOR} name="Studio Nacho" />
      </ShopHarness>,
    );
    expect(screen.getByTestId("creator-display")).toHaveTextContent("Studio Nacho");
    expect(screen.getByTestId("creator-ava-letter")).toHaveTextContent("S");
  });
});

describe("the card's price row", () => {
  const sale = { compareAtCredits: 20, priceCredits: 14, saleEndsAt: Date.now() + 86_400_000 };

  it("on sale: the new and the struck price, each read with its unit, and no MANA, a web3 wallet's card included", async () => {
    card(item({ ...sale, manaWei: "4020000000000000000" }), "web3");
    await settle();
    const now = screen.getByTestId("card-price-now");
    const was = screen.getByTestId("card-price-was");
    expect(now).toHaveTextContent("14");
    expect(within(now).getByText("14 Credits")).toBeTruthy();
    expect(within(was).getByText("was 20 Credits")).toBeTruthy();
    // The unit is for assistive technology only: clipped, never drawn beside the coin.
    for (const unit of [within(now).getByText("14 Credits"), within(was).getByText("was 20 Credits")]) {
      expect(getComputedStyle(unit)).toMatchObject({ position: "absolute", width: "1px", height: "1px", overflow: "hidden" });
    }
    expect(screen.queryByTestId("card-price-mana")).toBeNull();
    expect(now.parentElement).not.toHaveTextContent("MANA");
  });

  it("on sale with few units left at the price, says nothing about them: the hint is the item page's, not the card's", async () => {
    card(item({ ...sale, saleUnitsLeft: 3 }));
    await settle();
    expect(screen.getByTestId("card-price-was")).toBeTruthy();
    expect(screen.queryByText(/left at this price/i)).toBeNull();
  });

  it("a resale never shows the sale: no badge over its Resale tag and no struck price", async () => {
    card(item({ ...sale, listingType: "secondary", tokenId: "7", manaWei: "4020000000000000000" }), "web3");
    await settle();
    expect(screen.getByTestId("card-resale")).toBeTruthy();
    expect(screen.queryByTestId("card-sale-badge")).toBeNull();
    expect(screen.queryByTestId("card-price-was")).toBeNull();
  });

  it("the cart button takes the chips row's place on a card that has something to buy, VIEW on one that has not", async () => {
    const { unmount } = card(item());
    await settle();
    expect(screen.getByTestId("card-cart")).toBeTruthy();
    expect(screen.queryByTestId("card-view")).toBeNull();
    expect(screen.getByTestId("card-price").closest("[data-chips]")).not.toBeNull();
    unmount();
    card(item({ available: 0 }));
    await settle();
    expect(screen.queryByTestId("card-cart")).toBeNull();
    expect(screen.queryByTestId("card-add-round")).toBeNull();
    expectViewLinks();
    expect(screen.getByTestId("card-nfs").closest("[data-chips]")).not.toBeNull();
  });

  it("says NOT FOR SALE for a mint with no copies left, as upstream's browse card", async () => {
    card(item({ available: 0 }));
    await settle();
    expect(screen.getByTestId("card-nfs")).toHaveTextContent("Not for Sale");
    expect(screen.queryByTestId("card-sold-out")).toBeNull();
    // The design's NOT FOR SALE label, drawn by the shared price as every card's (My Items' too).
    expect(screen.getByTestId("card-nfs")).toHaveClass("shop-price");
    expect(screen.getByTestId("card-nfs")).toHaveAttribute("data-kind", "not-for-sale");
    expect(screen.getByTestId("card-nfs").closest("[data-rarity]")).not.toBeNull();
  });

  it("a view card, as a creator's unlisted item, says NOT FOR SALE and shows VIEW too, as upstream's", async () => {
    card(item({ available: 0 }), "signedOut", { mode: "view" });
    await settle();
    expect(screen.getByTestId("card-nfs")).toHaveTextContent("Not for Sale");
    expect(screen.queryByTestId("card-sold-out")).toBeNull();
    expect(screen.queryByTestId("card-cart")).toBeNull();
    expectViewLinks();
  });

  it("a store mint is for sale by its stock, not by a trade: none counted shows VIEW, some shows Add to cart", async () => {
    // A store row carries no trade id; its price row still prices it, so only the store rule keeps it off sale.
    const unknownStock = item({ acquisition: "store", available: undefined });
    delete unknownStock.tradeId;
    const { unmount } = card(unknownStock);
    await settle();
    expect(screen.queryByTestId("card-cart")).toBeNull();
    expectViewLinks();
    unmount();
    const inStock = item({ acquisition: "store", available: 5 });
    delete inStock.tradeId;
    card(inStock);
    await settle();
    expect(screen.getByTestId("card-cart")).toBeTruthy();
    expect(screen.queryByTestId("card-view")).toBeNull();
  });

  it("a priced item with no listing to buy keeps its price and shows VIEW, never an Add to cart it could not honour", async () => {
    const unlisted = item({ priceCredits: 14, available: 5 });
    delete unlisted.tradeId;
    card(unlisted);
    await settle();
    expect(screen.getByTestId("card-price")).toHaveTextContent("14");
    expect(screen.queryByTestId("card-cart")).toBeNull();
    expect(screen.queryByTestId("card-add-round")).toBeNull();
    expectViewLinks();
  });

  it("Add to cart puts the item in the cart and opens the drawer over the page, as upstream's card", async () => {
    shopCart.clear();
    shopCartDrawer.close();
    card(item({ available: 5 }));
    await settle();
    fireEvent.click(screen.getByTestId("card-cart"));
    expect(shopCart.getSnapshot().lines).toHaveLength(1);
    expect(shopCart.getSnapshot().lines[0]!.available).toBe(5);
    expect(shopCartDrawer.getSnapshot()).toEqual({ open: true, justAdded: 1 });
    expect(window.location.pathname).not.toBe("/shop/cart");
    shopCart.clear();
    shopCartDrawer.close();
  });

  it("keeps the thumbnail decorative: the link and the title already name the item", async () => {
    card(item());
    await settle();
    expect(screen.getByTestId("card-media").querySelector("img")?.getAttribute("alt")).toBe("");
  });
});

describe("the card's links", () => {
  it("preload the detail page's code once one is in view, a view card's included", async () => {
    const seen: { callback: IntersectionObserverCallback; el: Element }[] = [];
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(readonly callback: IntersectionObserverCallback) {}
        observe(el: Element) {
          seen.push({ callback: this.callback, el });
        }
        disconnect() {}
      },
    );
    for (const asset of [item(), item({ available: 0 })]) {
      seen.length = 0;
      const Stub = createRoutesStub([
        {
          path: "/shop/items",
          Component: () => (
            <ShopWalletProvider host={fixtureHost("signedOut")} cart={shopCart}>
              <AssetCard item={asset} />
            </ShopWalletProvider>
          ),
        },
        { path: "/shop/item/:contractAddress/:itemId", Component: () => null },
      ]);
      const { unmount } = render(<Stub initialEntries={["/shop/items"]} />);
      await settle();
      expect(document.querySelector('link[rel="modulepreload"]')).toBeNull();
      const link = screen.getByTestId(asset.available === 0 ? "card-view" : "card-link");
      const watched = seen.find((s) => s.el === link);
      expect(watched).toBeDefined();
      act(() => watched!.callback([{ isIntersecting: true, target: link } as unknown as IntersectionObserverEntry], {} as IntersectionObserver));
      await waitFor(() => expect(document.querySelector('link[rel="modulepreload"]')).not.toBeNull());
      unmount();
    }
  });
});
