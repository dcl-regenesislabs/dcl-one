// @vitest-environment jsdom
import "../test-setup";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLocation } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import { createDemo, DemoShell, type DemoScenario } from "../checkout/demo";
import type { FakeHandlers } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { BOOK } from "@shop/payment/fixtures";
import type { ShopWalletHost } from "@dcl/one-ui/apps/shop/session";
import CreditsPage from "./CreditsPage";
import { ORDER_NOT_FOUND } from "@dcl/one-ui/apps/shop/credits/payments-stripe";
import { RESUME_CART_KEY } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import { bindBuyNowTopUp, bindTopUpReturn, stashBuyNowTopUp, stashTopUpReturn, takeTopUpReturn } from "./returns";

afterEach(() => sessionStorage.clear());

/** The item page the credits page sends a Buy now buyer back to, showing the state it was handed. */
function ItemState() {
  const { state } = useLocation();
  return <p data-testid="item-state">{JSON.stringify(state)}</p>;
}

/** The NAMEs page, showing the state it was handed: `creditsAdded` is what opens Credits added for the NAME it saved. */
function NamesState() {
  const { state } = useLocation();
  return <p data-testid="names-state">{JSON.stringify(state)}</p>;
}

/** The cart, showing the state it was handed: `resumeCheckout` is what makes it pay on its own. */
function CartState() {
  const { state } = useLocation();
  return (
    <>
      <p>CART PAGE</p>
      <p data-testid="cart-state">{JSON.stringify(state)}</p>
    </>
  );
}

function renderCredits(s: Partial<DemoScenario> & { path?: string; handlers?: FakeHandlers } = {}) {
  const demo = createDemo({ session: "web3", ...s });
  const openExternal = vi.fn();
  const onSignIn = vi.fn();
  demo.services.openExternal = openExternal;
  demo.host.onSignIn = onSignIn;
  const view = render(
    <DemoShell demo={demo} path={s.path ?? "/shop/credits"} routes={{ "/shop/cart": <CartState />, "/shop/names": <NamesState />, "/shop/items": <p>ITEMS PAGE</p>, "/shop/item/:contract/:item": <ItemState /> }}>
      <CreditsPage />
    </DemoShell>,
  );
  return { demo, openExternal, onSignIn, ...view };
}

function renderBeforeSession(s: Partial<DemoScenario> & { path: string; handlers?: FakeHandlers }) {
  const demo = createDemo({ session: "web3", ...s });
  const shell = (host: ShopWalletHost) => (
    <DemoShell demo={{ ...demo, host }} path={s.path}>
      <CreditsPage />
    </DemoShell>
  );
  const view = render(shell({ ...demo.host, identity: null, walletKind: null, resolving: true }));
  return { demo, resolve: () => view.rerender(shell(demo.host)) };
}

describe("the credits page", () => {
  it("shows the server's packs in order; the balance and what is on hold live in the Shop's bars, as upstream", async () => {
    renderCredits({ balanceCents: 1234, held: { cents: 90, credits: 9, releasesAtSeconds: null, purchases: [] } });
    const packs = await screen.findAllByTestId("pack");
    expect(screen.queryByTestId("credits-balance")).toBeNull();
    expect(screen.queryByTestId("held-credits")).toBeNull();
    expect(packs.map((p) => p.getAttribute("aria-label"))).toEqual([
      "40 Credits for $5.99",
      expect.stringMatching(/^100 Credits for \$11\.99/),
      expect.stringMatching(/^260 Credits for \$29\.99/),
      expect.stringMatching(/^540 Credits for \$59\.99/),
    ]);
  });

  it("marks the pack the catalogue recommends with the featured tag", async () => {
    renderCredits();
    const packs = await screen.findAllByTestId("pack");
    expect(packs.map((p) => within(p).queryByText("Recommended") !== null)).toEqual([false, true, false, false]);
  });

  it("marks the second pack Recommended when the catalogue flags none", async () => {
    const packs = [
      { id: "credits_usd_5", usd: 5, credits: 50, order: 1 },
      { id: "credits_usd_15", usd: 15, credits: 150, order: 2 },
      { id: "credits_usd_25", usd: 25, credits: 250, order: 3 },
    ];
    renderCredits({ handlers: { packs: () => ({ packs }) } });
    const cards = await screen.findAllByTestId("pack");
    expect(cards.map((p) => p.hasAttribute("data-best"))).toEqual([false, true, false]);
    expect(within(cards[1]!).getByText("Recommended")).toBeInTheDocument();
  });

  it("signed out: the packs are visible, choosing one asks to sign in", async () => {
    const { onSignIn } = renderCredits({ session: "signedOut" });
    fireEvent.click((await screen.findAllByTestId("pack"))[1]!);
    expect(onSignIn).toHaveBeenCalled();
  });

  it("the node's card switch off: a note says so in place of the packs, and nothing is ordered", async () => {
    const { demo } = renderCredits({ cardPurchases: "paused" });
    const note = await screen.findByTestId("credits-card-closed");
    expect(note).toHaveAttribute("data-card", "paused");
    expect(note).toHaveTextContent(/paused for now/);
    expect(screen.queryAllByTestId("pack")).toHaveLength(0);
    expect(demo.shop.log.some((r) => r.name === "createPackOrder")).toBe(false);
  });

  it("the switch on, or a node without one: the packs, held as skeletons until the read lands", async () => {
    for (const card of ["open", undefined] as const) {
      const { unmount } = renderCredits(card ? { cardPurchases: card } : {});
      expect(screen.queryAllByTestId("pack")).toHaveLength(0);
      expect((await screen.findAllByTestId("pack")).length).toBeGreaterThan(0);
      expect(screen.queryByTestId("credits-card-closed")).toBeNull();
      unmount();
    }
  });

  it("a pack order the switch refuses (closed since the page read it) names the switch, not a failure", async () => {
    const refused = { status: 403, body: { ok: false, message: "card purchases are paused", code: "CARD_PURCHASES_PAUSED" } };
    renderCredits({ handlers: { createPackOrder: () => refused } });
    await act(async () => fireEvent.click((await screen.findAllByTestId("pack"))[1]!));
    expect(await screen.findByText(/paused for now/)).toBeInTheDocument();
  });

  it("choosing a pack sends the buyer to the hosted checkout", async () => {
    const { openExternal, demo } = renderCredits();
    const pack = (await screen.findAllByTestId("pack"))[1]!;
    await act(async () => fireEvent.click(pack));
    await waitFor(() => expect(openExternal).toHaveBeenCalledWith("https://checkout.stripe.com/c/pay/demo"));
    expect(demo.shop.log.find((r) => r.name === "createPackOrder")!.body).toMatchObject({ packId: "pack_10", source: "website" });
  });

  it("Stripe return, credited: the grant is shown", async () => {
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100, newBalance: 200 }) } });
    const success = (await screen.findByTestId("credits-success")).textContent;
    expect(success).toContain("Your purchase was successful!");
    expect(success).toContain("100 Credits Added to your account");
  });

  it("Stripe return, credited, for a cart that ran short: back to the cart to resume it", async () => {
    stashTopUpReturn("/shop/cart");
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    await screen.findByText("CART PAGE");
    expect(screen.getByTestId("cart-state")).toHaveTextContent('"resumeCheckout":true');
  });

  it("continuing the cart's own top-up order later: back to the cart, which waits for a press instead of paying what it holds now", async () => {
    stashTopUpReturn("/shop/cart");
    sessionStorage.setItem(RESUME_CART_KEY, "1");
    bindTopUpReturn("o-1");
    const first = renderCredits({
      handlers: {
        userCreditOrders: () => ({ orders: [{ id: "o-1", credits: 100, usdCents: 1199, status: "initiated", createdAt: Date.now() }], total: 1 }),
        resumePackOrder: () => ({ url: "https://checkout.stripe.com/c/pay/again" }),
      },
    });
    const order = await screen.findByTestId("credit-order");
    await act(async () => fireEvent.click(within(order).getByTestId("resume-order")));
    await waitFor(() => expect(first.openExternal).toHaveBeenCalled());
    expect(sessionStorage.getItem(RESUME_CART_KEY)).toBeNull();
    first.unmount();
    // Back from Stripe for that order: the cart, with no instruction to pay.
    renderCredits({ path: "/shop/credits?order=o-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    await screen.findByText("CART PAGE");
    expect(screen.getByTestId("cart-state")).not.toHaveTextContent("resumeCheckout");
    expect(screen.getByTestId("cart-state")).toHaveTextContent('"topUpOrder":"o-1"');
  });

  it("Stripe return, credited, for a NAME's top-up: back to the NAMEs page, with the Credits the order added", async () => {
    stashTopUpReturn("/shop/names");
    bindTopUpReturn("order-1");
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    const state = JSON.parse((await screen.findByTestId("names-state")).textContent ?? "null");
    // The account the Credits were added to: the NAMEs page shows Credits added only while it is signed in.
    expect(state).toMatchObject({ topUpOrder: "order-1", creditsAdded: 100, creditsFor: BOOK.buyer.toLowerCase() });
  });

  it("Stripe return, credited, for another order: a NAME's way back is not taken, and the grant is shown here", async () => {
    stashTopUpReturn("/shop/names");
    bindTopUpReturn("order-1");
    renderCredits({ path: "/shop/credits?order=order-2", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    expect(await screen.findByTestId("credits-success")).toBeTruthy();
    expect(screen.queryByTestId("names-state")).toBeNull();
    expect(takeTopUpReturn(Date.now(), "order-1")).toBeNull();
  });

  it("Stripe return, credited, for Buy now's top-up: back to the item, with the order it credited", async () => {
    const attempt = stashBuyNowTopUp({ path: "/shop/item/0xc0/7", account: BOOK.buyer, lineId: "line-7", credits: 12 });
    bindBuyNowTopUp(attempt, "order-1");
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    expect(await screen.findByTestId("item-state")).toHaveTextContent('"topUpOrder":"order-1"');
  });

  it("Stripe return, credited, for another order: Buy now's abandoned top-up is not finished, and is dropped", async () => {
    const attempt = stashBuyNowTopUp({ path: "/shop/item/0xc0/7", account: BOOK.buyer, lineId: "line-7", credits: 12 });
    bindBuyNowTopUp(attempt, "order-1");
    renderCredits({ path: "/shop/credits?order=order-2", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    expect(await screen.findByTestId("credits-success")).toBeTruthy();
    expect(screen.queryByTestId("item-state")).toBeNull();
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
  });

  it("a pack bought here, or an older order resumed, finishes nothing an earlier purchase left behind", async () => {
    stashBuyNowTopUp({ path: "/shop/item/0xc0/7", account: BOOK.buyer, lineId: "line-7", credits: 12 });
    const { openExternal } = renderCredits();
    await act(async () => fireEvent.click((await screen.findAllByTestId("pack"))[0]!));
    await waitFor(() => expect(openExternal).toHaveBeenCalled());
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
    expect(takeTopUpReturn()).toBeNull();
  });

  it("paid but not landed yet: 'on the way', never an error", async () => {
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "pending" }) } });
    expect((await screen.findByTestId("credits-pending")).textContent).toContain("Your Credits are on the way");
  });

  it("uses neutral wording when the order is still unconfirmed at the polling deadline", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "processing" }) } });
      await act(async () => vi.advanceTimersByTimeAsync(65_000));
      expect(screen.getByTestId("credits-pending")).toHaveTextContent("We couldn’t confirm your payment yet.");
      expect(screen.getByTestId("credits-pending")).not.toHaveTextContent("Your payment went through");
    } finally {
      vi.useRealTimers();
    }
  });

  it("an order nobody made ends on 'we couldn't find it', never on 'your payment went through'", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      renderCredits({ path: "/shop/credits?order=made-up", handlers: { packOrder: () => ({ status: 404, body: { ok: false, error: ORDER_NOT_FOUND, message: ORDER_NOT_FOUND } }) } });
      // Past the grace a lagging replica needs, while the poll would still be waiting for a payment.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(20_000);
      });
      // For this account: the node answers the same for an order another account paid for.
      expect((await screen.findByTestId("credits-error")).textContent).toContain(
        "We couldn't find that Credits purchase for this account. If you paid with another account, sign in with it to see your Credits.",
      );
      expect(screen.queryByTestId("credits-pending")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a failed grant says so; an unpaid order goes back to the packs with the canceled note", async () => {
    renderCredits({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "failed", error: "declined" }) } });
    expect((await screen.findByTestId("credits-error")).textContent).toContain("We couldn't add your Credits");
  });

  it("Stripe return on a full page load: waits for the session, then checks a signed-in buyer's order", async () => {
    const { demo, resolve } = renderBeforeSession({ path: "/shop/credits?order=order-1", handlers: { packOrder: () => ({ status: "credited", creditsGranted: 100 }) } });
    expect(screen.queryByTestId("credits-error")).toBeNull();
    resolve();
    expect((await screen.findByTestId("credits-success")).textContent).toContain("100 Credits Added to your account");
    expect(screen.queryByText(/you're signed out/)).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "packOrder" && r.params.orderId === "order-1")).toBe(true);
  });

  it("Stripe return on a full page load, truly signed out: says so once the session is read, and checks nothing", async () => {
    const { demo, resolve } = renderBeforeSession({ session: "signedOut", path: "/shop/credits?order=order-1" });
    expect(screen.queryByTestId("credits-error")).toBeNull();
    resolve();
    expect((await screen.findByTestId("credits-error")).textContent).toContain("Your payment went through, but you're signed out");
    expect(demo.shop.log.some((r) => r.name === "packOrder")).toBe(false);
  });

  it("canceled at Stripe: the order is retired and the packs come back with a note", async () => {
    const { demo } = renderCredits({ path: "/shop/credits?order=order-9&canceled=1", handlers: { cancelPackOrder: () => ({ ok: true }) } });
    await screen.findByText(/^Payment canceled/);
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "cancelPackOrder" && r.params.orderId === "order-9")).toBe(true));
  });

  it("an unfinished pack checkout can be continued from the recent purchases", async () => {
    const { openExternal } = renderCredits({
      handlers: {
        userCreditOrders: () => ({ orders: [{ id: "o-1", credits: 100, usdCents: 1199, status: "initiated", createdAt: Date.now() }], total: 1 }),
        resumePackOrder: () => ({ url: "https://checkout.stripe.com/c/pay/again" }),
      },
    });
    const order = await screen.findByTestId("credit-order");
    expect(order.textContent).toContain("Not paid yet");
    stashTopUpReturn("/shop/cart");
    await act(async () => fireEvent.click(within(order).getByTestId("resume-order")));
    await waitFor(() => expect(openExternal).toHaveBeenCalledWith("https://checkout.stripe.com/c/pay/again"));
    // An older order resumed is not the cart's top-up: crediting it must not send the buyer to pay the basket.
    expect(takeTopUpReturn()).toBeNull();
  });

  it("continuing the very order Buy now's top-up created keeps its way back to the item", async () => {
    const attempt = stashBuyNowTopUp({ path: "/shop/item/0xc0/7", account: BOOK.buyer, lineId: "line-7", credits: 12 });
    bindBuyNowTopUp(attempt, "o-1");
    const { openExternal } = renderCredits({
      handlers: {
        userCreditOrders: () => ({ orders: [{ id: "o-1", credits: 100, usdCents: 1199, status: "initiated", createdAt: Date.now() }], total: 1 }),
        resumePackOrder: () => ({ url: "https://checkout.stripe.com/c/pay/again" }),
      },
    });
    const order = await screen.findByTestId("credit-order");
    await act(async () => fireEvent.click(within(order).getByTestId("resume-order")));
    await waitFor(() => expect(openExternal).toHaveBeenCalled());
    expect(takeTopUpReturn(Date.now(), "o-1")?.path).toBe("/shop/item/0xc0/7?buy=resume");
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).not.toBeNull();
  });
});
