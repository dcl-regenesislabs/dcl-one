// @vitest-environment jsdom
import "@testing-library/jest-dom/vitest";
import { cleanup, act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLocation, useNavigate } from "react-router";
import { resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

afterEach(cleanup);

vi.hoisted(() => {
  Object.assign(window, {
    __vite_plugin_react_preamble_installed__: true,
    $RefreshSig$: () => (type: unknown) => type,
    $RefreshReg$: () => {},
  });
});

import { NavBar } from "@dcl/one-ui";
import { createShopClient, type ShopClient } from "@shop/api/shop";
import { shopCartDrawer } from "@shop/cart/drawer";
import { shopCart } from "@dcl/one-ui/apps/shop/wallet-account";
import { itemAsset } from "@shop/model/asset";
import { evmAddress } from "@shop/model/address";
import { marketplaceOn } from "@/features/shop/market/testing-flags";
import { catalogTransport, ShopHarness, type SessionKind } from "@/features/shop/discovery/fixtures";
import ChromeNavBridge from "@/features/components/chrome/ChromeNavBridge";
import ShopChrome, { shopTabs } from "./ShopChrome";
import ShopCreditsChip from "./ShopCreditsChip";
import { formatCreditsBalance } from "@shop/credits/balance-query";

beforeEach(resetIapModeCache);
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
  shopCart.clear();
  shopCartDrawer.close();
});
afterEach(() => {
  vi.unstubAllGlobals();
  window.history.pushState({}, "", "/");
});

function Where() {
  const { pathname } = useLocation();
  const navigate = useNavigate();
  return <>
    <output data-testid="where">{pathname}</output>
    <button onClick={() => navigate(-1)}>Browser Back</button>
    <button onClick={() => navigate(1)}>Browser Forward</button>
  </>;
}

async function chrome(entry: string, session: SessionKind = "signedOut", client?: ShopClient, withHeader = false) {
  render(
    <ShopHarness path="/shop/*" entry={entry} session={session} client={client}>
      {/* Production mounts the bridge in root.tsx and native-routes.tsx; ChromeLink routes through it. */}
      <ChromeNavBridge>
      <ShopChrome footer={false} topbar={withHeader ? (
        <NavBar
          sections={[]}
          account={{ name: "Bob", address: "0x0000000000000000000000000000000000000b0b" }}
          balanceAction={<ShopCreditsChip />}
          notifications={{ onSelect() {} }}
        />
      ) : undefined}>
        <Where />
      </ShopChrome>
      </ChromeNavBridge>
    </ShopHarness>,
  );
  await act(async () => {});
}

describe("the Shop frame", () => {
  it("lists the unified Shop's sections, the event only when one runs, My Items not in the iOS web view", () => {
    expect(shopTabs({ iap: false, eventLabel: null }).map((t) => t.id)).toEqual(["overview", "collectibles", "my-items"]);
    expect(shopTabs({ iap: true, eventLabel: "Halloween" }).map((t) => t.id)).toEqual(["overview", "event", "collectibles"]);
  });

  it("omits an event section when the event label contains only whitespace", () => {
    expect(shopTabs({ iap: false, eventLabel: "   " }).map((tab) => tab.id)).not.toContain("event");
  });

  it("keeps the accessible campaign label trimmed", () => {
    expect(shopTabs({ iap: false, eventLabel: "  Autumn  " }).find((tab) => tab.id === "event")?.label).toBe("Autumn");
  });

  it("renders the subnav; the cart shows its count and activity needs a session", async () => {
    shopCart.add({ asset: itemAsset(137, evmAddress("0x000000000000000000000000000000000000c011"), 7), display: { name: "Nacho Hat" }, quantity: 2 });
    await chrome("/shop/items/creator/0xabc", "web2");
    const subnav = screen.getAllByTestId("subnav")[0]!;
    expect(within(subnav).getByTestId("subnav-cart-badge")).toHaveTextContent("2");
    expect(within(subnav).getByTestId("subnav-activity")).toBeTruthy();
    expect(within(subnav).getByRole("link", { name: /buy credits/i }).getAttribute("href")).toBe("/shop/credits");
    expect(within(subnav).getByTestId("search")).toBeTruthy();
  });

  it("keeps the Shop tools and skip target when the host supplies its own header", async () => {
    await chrome("/shop/overview");

    const skip = screen.getByRole("link", { name: "Skip to content" });
    expect(skip.getAttribute("href")).toBe(`#${screen.getByRole("main").id}`);
    expect(screen.getByTestId("subnav-tabs")).toBeTruthy();
    expect(screen.queryByRole("link", { name: "Go to Decentraland home" })).toBeNull();
  });

  it("navigates between sections through the host's router", async () => {
    await chrome("/shop/overview");
    fireEvent.click(screen.getAllByRole("link", { name: "Collectibles" })[0]!);
    await waitFor(() => expect(screen.getByTestId("where")).toHaveTextContent("/shop/items"));
  });

  it("marks the active route when browser history moves back and forward", async () => {
    await chrome("/shop/overview");
    const tabs = within(screen.getByRole("navigation", { name: "Shop sections" }));
    fireEvent.click(tabs.getByRole("link", { name: "Collectibles" }));
    await tabs.findByRole("link", { name: "Collectibles", current: "page" });
    fireEvent.click(screen.getByRole("button", { name: "Browser Back" }));
    await tabs.findByRole("link", { name: "Overview", current: "page" });
    fireEvent.click(screen.getByRole("button", { name: "Browser Forward" }));
    await tabs.findByRole("link", { name: "Collectibles", current: "page" });
  });

  it("marks the cart page only through the cart button", async () => {
    await chrome("/shop/cart");
    expect(within(screen.getByTestId("subnav-tabs")).queryByRole("link", { name: "Cart" })).toBeNull();
    expect(within(screen.getByRole("navigation", { name: "Shop sections" })).queryByRole("link", { current: "page" })).toBeNull();
    expect(screen.getByTestId("subnav-cart")).toBeTruthy();
  });

  it("shows a signed-in buyer's credits in the global bar, before the bell, as a way to the pack picker", async () => {
    const balance = { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: 123_450, credits: 12_345 } };
    const transport = catalogTransport("ok", { "/v1/users/0x0000000000000000000000000000000000000b0b/credits": balance });
    const signer = { address: "0x0000000000000000000000000000000000000001", sign: async () => ({}) };
    await chrome("/shop/items", "web2", createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: async () => signer }), true);
    const chip = await screen.findByTestId("navbar-credits");
    expect(chip).toHaveTextContent("12,345");
    expect(chip.getAttribute("aria-label")).toBe("12,345 shop credits");
    expect(chip.getAttribute("href")).toBe("/shop/credits");
    expect(chip.compareDocumentPosition(screen.getByRole("button", { name: "Notifications" })) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("puts credits a purchase holds beside Buy Credits, and nothing there when none are held", async () => {
    const held = { cents: 90, credits: 9, releasesAtSeconds: null, purchases: [] };
    const balance = { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: 1_000, credits: 100, held } };
    const transport = catalogTransport("ok", { "/v1/users/0x0000000000000000000000000000000000000b0b/credits": balance });
    const signer = { address: "0x0000000000000000000000000000000000000001", sign: async () => ({}) };
    await chrome("/shop/items", "web2", createShopClient({ base: "http://shop.test", mode: "canonical", transport, signer: async () => signer }));
    const note = await screen.findByTestId("held-credits");
    expect(note.textContent).toContain("9");
    expect(note.compareDocumentPosition(screen.getAllByRole("link", { name: /buy credits/i })[0]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("shows no credits chip signed out", async () => {
    await chrome("/shop/items");
    expect(screen.queryByTestId("navbar-credits")).toBeNull();
  });

  it("writes the balance as ui2 does: whole credits, grouped", () => {
    expect(formatCreditsBalance(0)).toBe("0");
    expect(formatCreditsBalance(1234.9)).toBe("1,234");
  });

  it("the subnav's cart button opens the drawer, with no banner, and stays on the page", async () => {
    await chrome("/shop/items");
    fireEvent.click(screen.getAllByTestId("subnav-cart")[0]!);
    expect(screen.getByRole("dialog", { name: "Shopping cart" })).toBeTruthy();
    expect(screen.queryByTestId("cart-drawer-banner")).toBeNull();
    expect(screen.getByTestId("where")).toHaveTextContent("/shop/items");
  });

  it("mounts the drawer on a marketplace page too, where a card's Add to cart still opens it", async () => {
    await chrome("/shop/accounts/0x000000000000000000000000000000000000abcd");
    act(() => shopCartDrawer.added());
    expect(screen.getByRole("dialog", { name: "Shopping cart" })).toBeTruthy();
  });

  it("hides the credits entry in the iOS web view", async () => {
    window.history.pushState({}, "", "/?view=mobile-iap");
    await chrome("/shop/overview");
    expect(screen.queryByRole("link", { name: /buy credits/i })).toBeNull();
  });

  it("shows the Marketplace's tabs on its pages only to a visitor who has it; Settings is the Shop's", async () => {
    await chrome("/shop/accounts/0x1", "web2");
    expect(within(screen.getAllByTestId("subnav")[0]!).queryByRole("link", { name: "Land" })).toBeNull();
    document.body.innerHTML = "";
    onTestFinished(marketplaceOn());
    await chrome("/shop/accounts/0x1", "web3");
    expect(within(screen.getAllByTestId("subnav")[0]!).getAllByRole("link", { name: "Land" }).length).toBeGreaterThan(0);
    document.body.innerHTML = "";
    await chrome("/shop/settings", "web3");
    expect(screen.getAllByTestId("subnav")[0]!).toHaveAttribute("data-set", "shop");
  });

  it("marks a scrolled page in the scroll event itself, with hysteresis, and clears the mark on unmount", async () => {
    const scrollY = vi.spyOn(window, "scrollY", "get").mockReturnValue(0);
    onTestFinished(() => scrollY.mockRestore());
    const scrollTo = (y: number) => {
      scrollY.mockReturnValue(y);
      window.dispatchEvent(new Event("scroll"));
    };
    const { unmount } = render(
      <ShopHarness path="/shop/*" entry="/shop/overview" session="signedOut">
        <ShopChrome footer={false} />
      </ShopHarness>,
    );
    await act(async () => {});
    const subnav = screen.getAllByTestId("subnav")[0]!;
    const marks = () => [subnav.hasAttribute("data-scrolled"), document.body.hasAttribute("data-shop-scrolled")];
    expect(marks()).toEqual([false, false]);
    scrollTo(100);
    expect(marks()).toEqual([true, true]);
    scrollTo(10);
    expect(marks()).toEqual([true, true]);
    scrollTo(0);
    expect(marks()).toEqual([false, false]);
    unmount();
    expect(document.body.hasAttribute("data-shop-scrolled")).toBe(false);
  });
});
