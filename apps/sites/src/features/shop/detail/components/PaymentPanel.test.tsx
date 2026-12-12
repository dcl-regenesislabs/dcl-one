// @vitest-environment jsdom
import "../../test-setup";

import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setSplitPaymentForTests } from "@shop/payment/present";

import { manaFromWhole, usdCents, type ManaWei, type UsdCents } from "@shop/model/money";
import type { PurchaseOffer } from "@shop/model/purchase";
import type { Session } from "@shop/model/settlement";
import { nameRegistration, nameResale, parcelResale, SIGNED_OUT, storeMint, wearableResale, web2, web3, BOOK } from "@shop/payment/fixtures";
import { ruleFor } from "@shop/payment/rule";
import { withCreditsOutage } from "../fixtures";
import type { OffersStatus } from "@shop/checkout/offer-source";
import type { GuidanceRevalidation } from "../../wallet/ManaGuidance";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import PaymentPanel, { type ListingPrice, type WalletView } from "./PaymentPanel";

const WALLET: WalletView = { account: BOOK.buyer, walletAccount: BOOK.buyer, chainId: 137, pendingChainId: null, accountMismatch: false };

function show(
  offer: PurchaseOffer | null,
  session: Session,
  opts: {
    status?: OffersStatus;
    listing?: ListingPrice | null;
    wallet?: Partial<WalletView>;
    creditsBalance?: UsdCents | null;
    cardPurchases?: "open" | "paused";
    manaBalance?: ManaWei | null;
    setupUrl?: string;
    revalidation?: GuidanceRevalidation | null;
    sale?: { was: number; until?: number; offerStock: { claimed: number; total: number } | null; unitsLeft: number | null } | null;
    resale?: { soldOut: boolean; onViewAll(): void } | null;
    onBuyNow?: () => void;
  } = {},
) {
  const onBuy = vi.fn();
  const onAddToCart = vi.fn();
  const onRetry = vi.fn();
  render(
    <MemoryRouter>
      <PaymentPanel
        offer={offer}
        status={opts.status ?? (offer ? "ready" : "routeMissing")}
        listing={opts.listing ?? null}
        session={session}
        wallet={{ ...WALLET, ...opts.wallet }}
        item={{ name: "Nacho Hat", href: "/shop/item/0x1/7" }}
        creditsBalance={opts.creditsBalance}
        cardPurchases={opts.cardPurchases}
        manaBalance={opts.manaBalance}
        setupUrl={opts.setupUrl}
        revalidation={opts.revalidation}
        sale={opts.sale}
        resale={opts.resale}
        onBuyNow={opts.onBuyNow}
        onRetry={onRetry}
        onBuy={onBuy}
        onAddToCart={onAddToCart}
      />
    </MemoryRouter>,
  );
  return { onBuy, onAddToCart, onRetry };
}


// The split (Credits and MANA together) follows its rollout (`dapps-shop-credits-mana-split`), off unless a render says
// on: these tests cover it as it runs once it is offered.
let undoSplit: () => void = () => {};
beforeEach(() => {
  undoSplit = setSplitPaymentForTests(true);
});
afterEach(() => undoSplit());

describe("an eligible primary wearable (a store mint)", () => {
  it("web3: credits first and selected, MANA second in exact units, buy with credits", () => {
    const { onBuy } = show(storeMint(web3()), web3());
    const credits = screen.getByTestId("pay-credits") as HTMLInputElement;
    const mana = screen.getByTestId("pay-mana") as HTMLInputElement;
    expect(credits.checked).toBe(true);
    expect(mana.checked).toBe(false);
    expect(screen.getByTestId("price-credits").textContent).toContain("12");
    expect(screen.getByTestId("price-mana").textContent).toContain("2.3");
    fireEvent.click(screen.getByTestId("cta-buy"));
    expect(onBuy).toHaveBeenCalledWith("credits", expect.anything(), undefined);
  });

  it("web3: choosing MANA buys with MANA and names its network", () => {
    const { onBuy } = show(storeMint(web3()), web3());
    fireEvent.click(screen.getByTestId("pay-mana"));
    // The network is the price's: named on hover and on focus, as the site's top bar names its balances.
    expect(screen.queryByTestId("mana-network")).toBeNull();
    const price = screen.getByTestId("price-network");
    expect(price).toHaveAttribute("data-network", "polygon");
    fireEvent.mouseEnter(price.parentElement!);
    fireEvent.mouseEnter(price);
    expect(screen.getByText("MANA on Polygon")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("cta-buy"));
    expect(onBuy).toHaveBeenCalledWith("mana", expect.anything(), undefined);
  });

  it("web3 with some credits: the credits+MANA split is an opt-in inside the MANA choice only, and it is what Buy runs", () => {
    const { onBuy } = show(storeMint(web3()), web3(), { creditsBalance: usdCents(50) });
    expect(screen.queryByTestId("mixed-payment")).toBeNull();
    fireEvent.click(screen.getByTestId("pay-mana"));
    const split = screen.getByTestId("mixed-payment");
    expect(split.textContent).toBe("Use 5 Credits from your balance first and pay the other 1.3 MANA from your wallet.");
    expect(screen.getByTestId("pay-mixed")).not.toBeChecked();
    fireEvent.click(screen.getByTestId("cta-buy"));
    expect(onBuy).toHaveBeenLastCalledWith("mana", expect.anything(), undefined);
    fireEvent.click(screen.getByTestId("pay-mixed"));
    expect(screen.getByTestId("cta-buy")).toHaveAccessibleName("Buy with Credits and MANA");
    fireEvent.click(screen.getByTestId("cta-buy"));
    expect(onBuy).toHaveBeenLastCalledWith("mana", expect.anything(), expect.objectContaining({ credits: 5, creditsCents: 50 }));
  });

  it("the split follows the flags file as this page holds it: off while it is absent or false, on only when it says true", () => {
    // Without the tests' switch: only the page's rollout (`dapps-shop-credits-mana-split`) can offer it.
    undoSplit();
    const offer = storeMint(web3());
    expect(offer.splittable).toBe(true);
    const splitShown = (flags: Record<string, boolean> | null) => {
      primeRemoteFlags(flags);
      show(offer, web3(), { creditsBalance: usdCents(50) });
      fireEvent.click(screen.getByTestId("pay-mana"));
      const shown = screen.queryByTestId("mixed-payment") !== null;
      cleanup();
      return shown;
    };
    try {
      expect(splitShown(null)).toBe(false);
      expect(splitShown({})).toBe(false);
      expect(splitShown({ "dapps-shop-credits-mana-split": false })).toBe(false);
      expect(splitShown({ "dapps-shop-credits-mana-split": true })).toBe(true);
      // The flag on, for an offer the node does not mark (an older node, or its rollout off): nothing.
      primeRemoteFlags({ "dapps-shop-credits-mana-split": true });
      show({ ...offer, splittable: false }, web3(), { creditsBalance: usdCents(50) });
      fireEvent.click(screen.getByTestId("pay-mana"));
      expect(screen.queryByTestId("mixed-payment")).toBeNull();
    } finally {
      primeRemoteFlags(null);
    }
  });

  it("the split is not offered when the wallet's MANA cannot cover the rest", () => {
    show(storeMint(web3()), web3(), { creditsBalance: usdCents(50), manaBalance: manaFromWhole(1) as ManaWei });
    fireEvent.click(screen.getByTestId("pay-mana"));
    expect(screen.queryByTestId("mixed-payment")).toBeNull();
  });

  it("web2: credits only, no MANA option", () => {
    show(storeMint(web2()), web2());
    expect(screen.queryByTestId("pay-mana")).toBeNull();
    expect(screen.getByTestId("price-credits").textContent).toContain("12");
    expect(screen.getByTestId("cta-buy")).toHaveAccessibleName("Buy with Credits");
  });

  it("signed out: credits, and the action is to sign in", () => {
    const signIn = vi.fn();
    show(storeMint(SIGNED_OUT), SIGNED_OUT, { wallet: { onSignIn: signIn } });
    expect(screen.queryByTestId("pay-mana")).toBeNull();
    fireEvent.click(screen.getByTestId("cta-sign-in"));
    expect(signIn).toHaveBeenCalled();
    expect(screen.queryByTestId("state-signInRequired")).toBeNull();
  });

  it("short credits with the node's card switch off: no top-up link, a disabled buy and why", () => {
    show(storeMint(web3()), web3(), { creditsBalance: usdCents(30), cardPurchases: "paused" });
    expect(screen.getByTestId("state-topUpRequired")).toBeTruthy();
    expect(screen.queryByTestId("cta-top-up")).toBeNull();
    expect((screen.getByTestId("cta-buy") as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByTestId("card-closed").textContent).toContain("Buying Credits by card is paused for now.");
    cleanup();
    show(storeMint(web3()), web3(), { creditsBalance: usdCents(30), cardPurchases: "open" });
    expect(screen.getByTestId("cta-top-up")).toBeTruthy();
    expect(screen.queryByTestId("card-closed")).toBeNull();
  });

  it("signed out with no way to sign in here: the disabled buy says why", () => {
    show(storeMint(SIGNED_OUT), SIGNED_OUT);
    expect(screen.queryByTestId("cta-sign-in")).toBeNull();
    expect(screen.getByTestId("state-signInRequired")).toBeTruthy();
  });

  it("short credits: an explicit top-up, credits stay selected, nothing moves to MANA", () => {
    show(storeMint(web3()), web3(), { creditsBalance: usdCents(30) });
    expect((screen.getByTestId("pay-credits") as HTMLInputElement).checked).toBe(true);
    expect(screen.getByTestId("state-topUpRequired").textContent).toMatch(/Top up/);
    expect(screen.getByTestId("cta-top-up").getAttribute("href")).toBe("/shop/credits?returnTo=%2Fshop%2Fitem%2F0x1%2F7");
    expect(screen.queryByTestId("cta-buy")).toBeNull();
  });

  it("a credits outage: credits stay the main choice, unavailable with the reason and a retry; MANA stays second", () => {
    const { onRetry } = show(withCreditsOutage(storeMint(web3())), web3());
    expect((screen.getByTestId("pay-credits") as HTMLInputElement).checked).toBe(true);
    expect(screen.getByTestId("payment-outage").textContent).toMatch(/Credits price is unavailable right now: the MANA price feed/);
    expect((screen.getByTestId("cta-buy") as HTMLButtonElement).disabled).toBe(true);
    expect(screen.getByTestId("pay-mana")).toBeTruthy();
    fireEvent.click(screen.getByText("Retry"));
    expect(onRetry).toHaveBeenCalled();
  });

  it("a credits outage for web2 offers no MANA in its place", () => {
    show(withCreditsOutage(storeMint(web2())), web2());
    expect(screen.queryByTestId("pay-mana")).toBeNull();
    expect(screen.getByTestId("payment-outage")).toBeTruthy();
  });
});

describe("a creator's sale on the Credits price (Figma pdp-buy-section, type=offer)", () => {
  const until = Date.now() + 3 * 86_400_000;

  it("should strike the price before the sale next to the current one, with the time left as a tag, in the price row", () => {
    show(storeMint(web3()), web3(), { sale: { was: 15, until, offerStock: null, unitsLeft: null } });
    const row = screen.getByTestId("item-price");
    const was = screen.getByTestId("detail-price-was");
    expect(row).toContainElement(was);
    expect(was.tagName).toBe("S");
    expect(was.textContent).toContain("15");
    expect(was.textContent).toContain("Original price: 15 Credits");
    const timer = screen.getByTestId("detail-countdown");
    expect(row).toContainElement(timer);
    expect(timer).toHaveAttribute("data-variant", "label");
    expect(timer.textContent).toMatch(/^Ends in \d+d/);
  });

  it("should draw the coupon's scale under the price row when the coupon limits the offer, and no units hint", () => {
    show(storeMint(web3()), web3(), { sale: { was: 15, until, offerStock: { claimed: 12, total: 24 }, unitsLeft: 3 } });
    const stock = screen.getByTestId("detail-offer-stock");
    expect(stock.textContent).toContain("Limited offer stock");
    expect(stock.textContent).toContain("12 of 24 claimed");
    expect(stock.textContent).toContain("50% claimed");
    expect(screen.queryByTestId("detail-units-left")).toBeNull();
  });

  it("should say how few units are left at that price when the coupon sets no limit worth a bar", () => {
    show(storeMint(web3()), web3(), { sale: { was: 50, until, offerStock: null, unitsLeft: 8 } });
    expect(screen.getByTestId("detail-units-left").textContent).toBe("Only 8 left at this price");
    expect(screen.queryByTestId("detail-offer-stock")).toBeNull();
  });

  it("should draw none of it while MANA is the price shown", () => {
    show(storeMint(web3()), web3(), { sale: { was: 15, until, offerStock: { claimed: 12, total: 24 }, unitsLeft: 3 } });
    fireEvent.click(screen.getByTestId("pay-mana"));
    expect(screen.queryByTestId("detail-price-was")).toBeNull();
    expect(screen.queryByTestId("detail-countdown")).toBeNull();
    expect(screen.queryByTestId("detail-offer-stock")).toBeNull();
  });
});

describe("a resale offered on the item page (Figma pdp-buy-section, type=secondary)", () => {
  it("should say Not for Sale and Sold out, label the MANA price as the resale's with its hint, and open the resellers", () => {
    const onViewAll = vi.fn();
    show(wearableResale(web3()), web3(), { resale: { soldOut: true, onViewAll }, onBuyNow: vi.fn() });
    const status = screen.getByTestId("resale-status");
    expect(status.textContent).toBe("Not for SaleSold out");
    expect(screen.getByTestId("item-price").closest(".shop-pay__row")?.textContent).toContain("Resale price");
    const mana = screen.getByTestId("resale-mana");
    expect(mana).toHaveAttribute("tabindex", "0");
    expect(mana).toHaveAttribute("aria-description", "A resale is paid in MANA, Decentraland's currency, on Polygon.");
    fireEvent.click(screen.getByTestId("view-resellers"));
    expect(onViewAll).toHaveBeenCalledTimes(1);
  });

  it("should leave Sold out off while the creator's stock isn't gone", () => {
    show(wearableResale(web3()), web3(), { resale: { soldOut: false, onViewAll: vi.fn() }, onBuyNow: vi.fn() });
    expect(screen.getByTestId("resale-status").textContent).toBe("Not for Sale");
  });

  it("should keep the plain price row without a resale", () => {
    show(storeMint(web3()), web3());
    expect(screen.queryByTestId("resale-status")).toBeNull();
    expect(screen.queryByTestId("resale-mana")).toBeNull();
    expect(screen.queryByTestId("view-resellers")).toBeNull();
  });
});

describe("the phone's pinned buy bar (Figma pdp-buy-bar)", () => {
  let report: ((...intersecting: boolean[]) => void) | null = null;
  beforeEach(() => {
    report = null;
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(private cb: (entries: { isIntersecting: boolean }[]) => void) {}
        observe() {
          report = (...intersecting) => this.cb(intersecting.map((isIntersecting) => ({ isIntersecting })));
        }
        disconnect() {}
      },
    );
  });
  afterEach(() => vi.unstubAllGlobals());

  it("should stay hidden while the panel's own buttons are in view", () => {
    show(storeMint(web3()), web3());
    act(() => report!(true));
    expect(screen.getByTestId("buy-bar")).not.toBeVisible();
  });

  it("should show the price, Buy now and the cart once the buttons are out of view, and act as they do", () => {
    const { onBuy, onAddToCart } = show(storeMint(web3()), web3());
    act(() => report!(false));
    const bar = screen.getByTestId("buy-bar");
    expect(bar).not.toHaveAttribute("hidden");
    expect(bar.textContent).toContain("12");
    fireEvent.click(within(bar).getByTestId("bar-buy"));
    expect(onBuy).toHaveBeenCalledWith("credits", expect.anything(), undefined);
    const cart = within(bar).getByTestId("bar-add-to-cart");
    expect(cart).toHaveAccessibleName(screen.getByTestId("cta-add-to-cart").getAttribute("aria-label")!);
    fireEvent.click(cart);
    expect(onAddToCart).toHaveBeenCalledWith(null);
    act(() => report!(true));
    expect(bar).toHaveAttribute("hidden");
  });

  it("should follow the latest crossing when one callback carries several, oldest first", () => {
    show(storeMint(web3()), web3());
    // A fast fling: out of view, then back in, delivered together. The bar follows the "in", not the stale "out".
    act(() => report!(false, true));
    expect(screen.getByTestId("buy-bar")).toHaveAttribute("hidden");
    act(() => report!(true, false));
    expect(screen.getByTestId("buy-bar")).not.toHaveAttribute("hidden");
  });
});

describe("a MANA-only purchase", () => {
  it("web3 resale: MANA only, no credit price, no top-up, no credits+MANA", () => {
    show(wearableResale(web3()), web3(), { creditsBalance: usdCents(5) });
    const panel = screen.getByTestId("payment-panel");
    expect(panel.dataset.manaOnly).toBeDefined();
    expect(screen.queryByTestId("pay-credits")).toBeNull();
    expect(panel.textContent).not.toMatch(/Credit/);
    // Who the seller is paid by is no buyer's business: no reasons line under the price.
    expect(screen.queryByTestId("mana-only-reasons")).toBeNull();
    expect(panel.textContent).not.toContain("This is a resale");
    expect(screen.getByTestId("cta-buy")).toHaveAccessibleName("Buy with MANA");
  });

  it("web2 resale on Polygon: MANA on Polygon, never credits, and no wallet asked for (its in-app signer pays it)", () => {
    show(wearableResale(web2()), web2());
    const panel = screen.getByTestId("payment-panel");
    expect(screen.getByTestId("price-network")).toHaveAttribute("data-network", "polygon");
    expect(panel.textContent).not.toMatch(/Credit/);
    expect(panel.textContent).not.toContain("This purchase is paid in MANA");
    expect(screen.queryByTestId("what-you-need")).toBeNull();
    expect(screen.queryByRole("link", { name: "Set up a wallet" })).toBeNull();
  });

  it("web2 NAME resale on Ethereum: the panel as ever, Buy and 'What do I need to buy this?' open what it takes, no cart", () => {
    const switchAccount = vi.fn();
    const { onBuy } = show(nameResale(web2()), web2(), { wallet: { onSwitchAccount: switchAccount }, setupUrl: "https://example.org/wallets" });
    const panel = screen.getByTestId("payment-panel");
    expect(screen.getByTestId("price-network")).toHaveAttribute("data-network", "ethereum");
    expect(panel.textContent).not.toMatch(/Credit/);
    // No guidance box in the panel: it is the dialog's.
    expect(panel.textContent).not.toContain("This purchase is paid in MANA");
    expect(screen.getByTestId("cta-add-to-cart")).toBeDisabled();
    const buy = screen.getByTestId("cta-buy-guide");
    expect(buy).toHaveAccessibleName("Buy with MANA");
    fireEvent.click(buy);
    expect(onBuy).not.toHaveBeenCalled();
    const guide = screen.getByTestId("buy-guide");
    expect(guide.textContent).toContain("MANA on Ethereum");
    expect(guide.textContent).toContain("ETH on Ethereum");
    expect(within(guide).getByRole("link", { name: "Learn how to set one up" })).toHaveAttribute("href", "https://example.org/wallets");
    fireEvent.click(within(guide).getByRole("button", { name: "Switch to a web3 wallet" }));
    expect(switchAccount).toHaveBeenCalledOnce();
  });

  it("web2 on Ethereum: 'What do I need to buy this?' opens the same guide", () => {
    show(nameResale(web2()), web2());
    fireEvent.click(screen.getByTestId("what-you-need"));
    expect(screen.getByTestId("buy-guide")).toBeInTheDocument();
  });

  it("web2 LAND on Ethereum: MANA on Ethereum, what it takes (gas included) in the guide, and no credit wording", () => {
    show(parcelResale(web2()), web2());
    const panel = screen.getByTestId("payment-panel");
    expect(screen.getByTestId("price-network")).toHaveAttribute("data-network", "ethereum");
    expect(panel.textContent).not.toMatch(/Credit/);
    fireEvent.click(screen.getByTestId("what-you-need"));
    expect(screen.getByTestId("buy-guide").textContent).toContain("ETH on Ethereum, to pay the network fee (gas)");
  });

  it("a wallet on another account than the session: explicit switch before a MANA purchase", () => {
    const switchAccount = vi.fn();
    show(wearableResale(web3()), web3(), { wallet: { accountMismatch: true, walletAccount: BOOK.reseller, onSwitchAccount: switchAccount } });
    expect((screen.getByTestId("cta-buy") as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(screen.getByText("Switch account"));
    expect(switchAccount).toHaveBeenCalled();
  });
});

describe("NAME registration", () => {
  it("web3: credits first, the registrar's MANA second", () => {
    show(nameRegistration(web3()), web3());
    expect((screen.getByTestId("pay-credits") as HTMLInputElement).checked).toBe(true);
    expect(screen.getByTestId("price-mana").textContent).toContain("100");
  });
});

describe("before the server answers", () => {
  const listing = (session: Session): ListingPrice => ({
    eligibility: ruleFor({ asset: storeMint(session).asset, kind: "wearable", sale: "primaryMint", bundle: false, settlement: [] }, session),
    credits: 12,
    mana: null,
    chainId: 137,
  });

  it("loading: a skeleton, no price committed", () => {
    show(null, web3(), { status: "loading", listing: listing(web3()) });
    expect(screen.getByTestId("payment-loading").getAttribute("aria-busy")).toBe("true");
  });

  it("no quote route: the rule's choices from the listing, unavailable, with the explanation and a retry", () => {
    show(null, web3(), { status: "routeMissing", listing: listing(web3()) });
    expect((screen.getByTestId("pay-credits") as HTMLInputElement).checked).toBe(true);
    expect(screen.getByTestId("pay-mana")).toBeTruthy();
    expect(screen.getByTestId("price-credits").textContent).toContain("12");
    expect(screen.getByTestId("payment-outage").textContent).toContain("can't be confirmed");
    expect((screen.getByTestId("cta-buy") as HTMLButtonElement).disabled).toBe(true);
  });

  it("signed out with a failed quote: the listing's credit price and an active Buy now that signs in, no error yet", () => {
    const signIn = vi.fn();
    show(null, SIGNED_OUT, { status: "failed", listing: listing(SIGNED_OUT), wallet: { onSignIn: signIn } });
    expect(screen.getByTestId("item-price").textContent).toContain("12");
    expect(screen.queryByTestId("payment-outage")).toBeNull();
    expect(screen.queryByTestId("pay-mana")).toBeNull();
    const cta = screen.getByTestId("cta-sign-in") as HTMLButtonElement;
    expect(cta.disabled).toBe(false);
    expect(cta.textContent).toMatch(/Buy now/i);
    fireEvent.click(cta);
    expect(signIn).toHaveBeenCalled();
  });

  it("a failed quote for a resale keeps it MANA only with the guidance", () => {
    const session = web2();
    const resale = nameResale(session);
    const eligibility = ruleFor(resale, session);
    show(null, session, { status: "failed", listing: { eligibility, credits: null, mana: manaFromWhole(2), chainId: 1 } });
    const panel = screen.getByTestId("payment-panel");
    expect(panel.textContent).toContain("could not be loaded");
    expect(panel.textContent).toContain("This purchase is paid in MANA");
    expect(panel.textContent).not.toMatch(/Credit/);
  });
});
