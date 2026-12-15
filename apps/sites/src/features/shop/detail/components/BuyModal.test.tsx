// @vitest-environment jsdom
import "../../test-setup";
// Buy now's dialog over the cart's own fakes (checkout/demo): the screens upstream's BuyModal shows, and that the
// purchase goes through the cart's checkout without ever touching the buyer's cart.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode, useState, type ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setSplitPaymentForTests } from "@shop/payment/present";

import type { CartAddInput } from "@shop/cart/store";
import { createDemo, DemoShell, type DemoScenario } from "../../checkout/demo";
import { RESUME_CART_KEY } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import { takeBuyNowReturn, takeTopUpReturn } from "../../credits/returns";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { requireContracts } from "@/data/lib/shop/checkout/chain/contracts";
import { batchAuthorization, relayedApproval, type FakeHandlers } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { evmAddress } from "@shop/model/address";
import { CHAIN } from "@shop/model/chain";
import { usdCents } from "@shop/model/money";
import type { PurchaseOffer } from "@shop/model/purchase";
import { BOOK, storeMint } from "@shop/payment/fixtures";
import type { OfferFetcher } from "@shop/cart/revalidate";
import BuyModal, { resetBuyNowCarts, splitReason } from "./BuyModal";
import { readSplitHold, SPLIT_EXPIRY_CONFIRM_MS, SPLIT_HOLD_MS, splitHoldLine } from "@dcl/one-ui/apps/shop/checkout/purchase/splitHold";

const PATH = "/shop/item/0x00000000000000000000000000000000000000c0/7";

beforeEach(() => {
  sessionStorage.clear();
  localStorage.clear();
  resetBuyNowCarts();
});
afterEach(() => {
  sessionStorage.clear();
  localStorage.clear();
  resetBuyNowCarts();
});

type Opts = {
  resume?: { credits: number; lineId?: string; account?: string };
  strict?: boolean;
  tweak?: (demo: ReturnType<typeof createDemo>) => void;
  onResumeUsed?: () => void;
  /** When the server quoted the offer the page showed (epoch ms); the fixture's is long ago. */
  seenAt?: number;
  /** More pages the dialog may lead to. */
  routes?: Record<string, ReactNode>;
  /** The page has moved to another asset or listing since the dialog opened. */
  changed?: boolean;
};

function renderBuy(s: Omit<DemoScenario, "lines">, opts: Opts = {}) {
  const demo = createDemo({ ...s, lines: [{ offer: (x) => storeMint(x), name: "Rainbow Hat", rarity: "epic", category: "wearable" }] });
  opts.tweak?.(demo);
  const first = demo.lines[0]!;
  const seen = first.seen && opts.seenAt !== undefined ? { ...first.seen, quotedAt: opts.seenAt } : first.seen;
  const line: CartAddInput = { asset: first.asset, listing: first.listing, display: first.display, seen };
  // The buyer's own cart holds nothing, and Buy now never puts anything in it.
  demo.cart.clear();
  const opened: string[] = [];
  demo.services.openExternal = (url) => void opened.push(url);
  let closed = 0;
  const resume = opts.resume ? { account: opts.resume.account ?? BOOK.buyer.toLowerCase(), lineId: opts.resume.lineId ?? first.id, credits: opts.resume.credits } : null;
  // The page's "moved to another listing", which a test can flip while the dialog is open.
  let setChangedNow: (next: boolean) => void = () => {};
  function Dialog() {
    const [now, set] = useState(opts.changed);
    setChangedNow = set;
    return <BuyModal line={line} returnPath={PATH} resume={resume} onResumeUsed={opts.onResumeUsed} onClose={() => (closed += 1)} changed={now} />;
  }
  const dialog = (
    <DemoShell demo={demo} path={PATH} routes={{ "/shop/my-items": <p>MY ITEMS</p>, ...opts.routes }}>
      <Dialog />
    </DemoShell>
  );
  const view = render(opts.strict ? <StrictMode>{dialog}</StrictMode> : dialog);
  return { demo, opened, closed: () => closed, lineId: first.id, holdLine: splitHoldLine(first.asset), unmount: view.unmount, line, setChanged: (next: boolean) => act(() => setChangedNow(next)) };
}

const holdMana = (wei: bigint) => (d: ReturnType<typeof createDemo>) => void d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, wei);

/** The one credit the split's credits leg takes, signed for the Shop's own manager. */
// The node's answer for a Credits part of the demo's 2.3 MANA mint: the part's share of its MANA,
// floor(2.3 MANA * creditsCents / usdPriceCents), charged at the part's cents.
const STORE_PRICE_WEI = 2_300n * 10n ** 15n;
const singleCredit: NonNullable<FakeHandlers["authorizeCredit"]> = ({ body }) => {
  const { usdPriceCents, creditsCents } = body as { usdPriceCents: number; creditsCents?: number };
  const cents = creditsCents ?? usdPriceCents;
  const value = ((STORE_PRICE_WEI * BigInt(cents)) / BigInt(usdPriceCents)).toString();
  const one = batchAuthorization([{ usdPriceCents: cents }]);
  const credit = { ...one.credit, amount: value, availableAmount: value };
  return { ...one, credit, maxCreditedValue: value, usdCents: cents };
};

async function settledDialog(): Promise<HTMLElement> {
  const dialog = await screen.findByTestId("buy-modal");
  await waitFor(() => expect(dialog.querySelector("[data-phase]")?.getAttribute("data-phase")).not.toBe("loading"));
  return dialog;
}

const authorizations = (demo: ReturnType<typeof createDemo>) => demo.shop.log.filter((r) => r.name === "authorizeCreditBatch");

async function pressBuy(dialog: HTMLElement) {
  const buy = within(dialog).getByTestId("buy-modal-buy");
  await waitFor(() => expect(buy).toBeEnabled());
  await act(async () => fireEvent.click(buy));
}

/** The dialog's price check, answered only when the test says so. */
function heldOffers() {
  let answer: (offers: Record<string, PurchaseOffer | null>) => void = () => {};
  const fetchOffers = vi.fn<OfferFetcher>(() => new Promise((resolve) => (answer = resolve)));
  return { fetchOffers, answer: (offers: Record<string, PurchaseOffer | null>) => act(async () => answer(offers)) };
}

const phaseOf = (dialog: HTMLElement) => dialog.querySelector("[data-phase]")?.getAttribute("data-phase");

// The split (Credits and MANA together) follows its rollout (`dapps-shop-credits-mana-split`), off unless a render says
// on: these tests cover it as it runs once it is offered.
let undoSplit: () => void = () => {};
beforeEach(() => {
  undoSplit = setSplitPaymentForTests(true);
});
afterEach(() => undoSplit());

describe("Buy now's dialog", () => {
  it("the offer the page showed moments ago shows the price at once; Buy waits for the check", async () => {
    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    expect(check.fetchOffers).toHaveBeenCalledTimes(1);
    expect(within(dialog).getByRole("heading", { name: /^Buy Item — / })).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("Rainbow Hat");
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
    await check.answer({ [lineId]: line.seen! });
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-buy")).toBeEnabled());
    expect(within(dialog).queryByTestId("price-changed")).toBeNull();
  });

  it("opened again later with the page's fresh offer, it shows the price at once: the line holds that offer before the check starts", async () => {
    // A first open, long after its offer was quoted: the dialog waits for the check.
    const first = renderBuy({ session: "web2" }, { seenAt: Date.now() - 60_000 });
    await settledDialog();
    first.unmount();

    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await screen.findByTestId("buy-modal");
    await waitFor(() => expect(phaseOf(dialog)).toBe("ready"));
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
    await check.answer({ [lineId]: line.seen! });
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-buy")).toBeEnabled());
  });

  describe("opened again with a different price than the earlier open", () => {
    /** The fixture's offer with its Credits quote at `cents`. */
    const pricedAt = (offer: NonNullable<CartAddInput["seen"]>, cents: number) => ({
      ...offer,
      quotes: offer.quotes.map((q) => (q.method === "credits" ? { ...q, quoted: usdCents(cents) } : q)),
    });
    /** A first open at 12 Credits long ago, then a second with the page's fresh 6-Credit offer and the check held. */
    async function reopenAtSix() {
      const first = renderBuy({ session: "web2" }, { seenAt: Date.now() - 60_000 });
      await settledDialog();
      const twelve = first.line.seen!;
      first.unmount();
      const check = heldOffers();
      const { lineId } = renderBuy(
        { session: "web2" },
        {
          seenAt: Date.now(),
          tweak: (d) => {
            d.services.fetchOffers = check.fetchOffers;
            Object.assign(d.lines[0]!, { seen: pricedAt(d.lines[0]!.seen!, 60) });
          },
        },
      );
      const dialog = await screen.findByTestId("buy-modal");
      await waitFor(() => expect(phaseOf(dialog)).toBe("ready"));
      expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("6");
      return { dialog, check, lineId, twelve };
    }

    it("the server pricing it at the earlier open's 12 Credits is a change from the 6 on screen: the notice shows", async () => {
      const { dialog, check, lineId, twelve } = await reopenAtSix();
      await check.answer({ [lineId]: twelve });
      expect(await within(dialog).findByTestId("price-changed")).toBeTruthy();
      expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("12");
    });

    it("the server confirming the 6 on screen is no change: Buy, no notice", async () => {
      const { dialog, check, lineId, twelve } = await reopenAtSix();
      await check.answer({ [lineId]: pricedAt(twelve, 60) });
      await waitFor(() => expect(within(dialog).getByTestId("buy-modal-buy")).toBeEnabled());
      expect(within(dialog).queryByTestId("price-changed")).toBeNull();
    });
  });

  it("opened on a listing the page has since moved from: Buy stays off once the check answers, and the dialog asks to review again", async () => {
    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { seenAt: Date.now(), changed: true, tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    await check.answer({ [lineId]: line.seen! });
    expect(await within(dialog).findByTestId("purchase-changed")).toHaveTextContent("This listing changed. Close and review it again.");
    await act(async () => {
      await new Promise((r) => setTimeout(r, 20));
    });
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
  });

  it("a check still running after a moment says why Buy waits, and the notice goes with the answer", async () => {
    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    expect(within(dialog).queryByTestId("buy-modal-quoting")).toBeNull();
    expect(await within(dialog).findByTestId("buy-modal-quoting")).toHaveTextContent("Checking prices and availability…");
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
    await check.answer({ [lineId]: line.seen! });
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-buy")).toBeEnabled());
    expect(within(dialog).queryByTestId("buy-modal-quoting")).toBeNull();
  });

  it("a check that finds the price changed turns the shown price to the change notice", async () => {
    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    const seen = line.seen!;
    await check.answer({ [lineId]: { ...seen, quotes: seen.quotes.map((q) => (q.method === "credits" ? { ...q, quoted: usdCents(135) } : q)) } });
    expect(await within(dialog).findByTestId("price-changed")).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("14");
  });

  it("an offer the page showed long ago waits for the check", async () => {
    const check = heldOffers();
    const { line, lineId } = renderBuy({ session: "web2" }, { tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await screen.findByTestId("buy-modal");
    await waitFor(() => expect(check.fetchOffers).toHaveBeenCalledTimes(1));
    expect(phaseOf(dialog)).toBe("loading");
    await check.answer({ [lineId]: line.seen! });
    await waitFor(() => expect(phaseOf(dialog)).toBe("ready"));
  });

  describe("on a listing the page has moved from, nothing new starts", () => {
    it("the method step: Buy stays off, and pressing it signs, authorizes and sends nothing", async () => {
      const { demo } = renderBuy({ session: "web3" }, { changed: true, seenAt: Date.now(), tweak: holdMana(10n ** 21n) });
      const dialog = await settledDialog();
      const step = await within(dialog).findByTestId("payment-method-step");
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Credits/ }));
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
      expect(within(dialog).getByTestId("purchase-changed")).toBeTruthy();
      const confirm = within(step).getByRole("button", { name: "Buy" });
      await act(async () => {
        await new Promise((r) => setTimeout(r, 20));
      });
      expect(confirm).toBeDisabled();
      await act(async () => fireEvent.click(confirm));
      expect(screen.queryByTestId("authorize-step-action")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(authorizations(demo)).toHaveLength(0);
    });

    it("back from a top-up: it doesn't finish on its own, says why, and hands the resume back", async () => {
      let used = 0;
      const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 12 }, changed: true, onResumeUsed: () => (used += 1) });
      const dialog = await settledDialog();
      expect(await within(dialog).findByTestId("purchase-changed")).toBeTruthy();
      await act(async () => {
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(authorizations(demo)).toHaveLength(0);
      expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
      expect(used).toBe(1);
    });

    it("short on Credits: no pack checkout is created and nothing leaves for Stripe", async () => {
      const { demo, opened } = renderBuy({ session: "web2", balanceCents: 30 }, { changed: true });
      const dialog = await settledDialog();
      expect(within(dialog).getByTestId("purchase-changed")).toBeTruthy();
      const topUp = within(dialog).getByTestId("buy-modal-topup");
      expect(topUp).toBeDisabled();
      await act(async () => fireEvent.click(topUp));
      expect(opened).toEqual([]);
      expect(demo.shop.log.some((r) => r.name === "createPackOrder")).toBe(false);
      expect(takeBuyNowReturn(PATH, BOOK.buyer, "order-pack_10")).toBeNull();
    });

    it("the page moves while the MANA approval is open: nothing is approved or sent, and Buy stays off", async () => {
      const { demo, setChanged } = renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
      const dialog = await settledDialog();
      const step = await within(dialog).findByTestId("payment-method-step");
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Credits/ }));
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
      const confirm = within(step).getByRole("button", { name: "Buy" });
      await waitFor(() => expect(confirm).toBeEnabled());
      await act(async () => fireEvent.click(confirm));
      const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
      setChanged(true);
      await act(async () => fireEvent.click(approve));
      await waitFor(() => expect(screen.queryByTestId("authorize-step-action")).toBeNull());
      await act(async () => {
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(authorizations(demo)).toHaveLength(0);
    });

    /** Waits until the wallet has been asked to sign or send, its prompt held open (`next: "hold"`). */
    const walletAsked = (demo: ReturnType<typeof createDemo>) =>
      waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toBe(true), { timeout: 5000 });

    it("the page moves after the wallet is asked to sign the MANA approval: the approval isn't sent, and neither is the sale", async () => {
      const { demo, setChanged } = renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
      const dialog = await settledDialog();
      const step = await within(dialog).findByTestId("payment-method-step");
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Credits/ }));
      fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
      const confirm = within(step).getByRole("button", { name: "Buy" });
      await waitFor(() => expect(confirm).toBeEnabled());
      await act(async () => fireEvent.click(confirm));
      const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
      demo.wallet.next = "hold";
      await act(async () => fireEvent.click(approve));
      await walletAsked(demo);
      setChanged(true);
      await act(async () => {
        demo.wallet.release();
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(authorizations(demo)).toHaveLength(0);
    });

    it("the page moves after the wallet is asked to sign the Credits sale: nothing is relayed, and the credit goes back", async () => {
      const { demo, setChanged } = renderBuy({ session: "web3" });
      const dialog = await settledDialog();
      demo.wallet.next = "hold";
      await pressBuy(dialog);
      await walletAsked(demo);
      // The credit was asked for before the wallet: the review still stood then.
      expect(authorizations(demo)).toHaveLength(1);
      setChanged(true);
      await act(async () => {
        demo.wallet.release();
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("a Credits signature still held when the dialog goes is never relayed, and its credit goes back", async () => {
      const { demo, unmount } = renderBuy({ session: "web3" });
      const dialog = await settledDialog();
      demo.wallet.next = "hold";
      await pressBuy(dialog);
      await walletAsked(demo);
      expect(authorizations(demo)).toHaveLength(1);
      unmount();
      await act(async () => {
        demo.wallet.release();
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("a change undone before the wallet answers doesn't bring the attempt back: nothing is relayed without a new confirmation", async () => {
      const { demo, setChanged } = renderBuy({ session: "web3" });
      const dialog = await settledDialog();
      demo.wallet.next = "hold";
      await pressBuy(dialog);
      await walletAsked(demo);
      setChanged(true);
      setChanged(false);
      await act(async () => {
        demo.wallet.release();
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("the page moves while the split's approval is open: no credit is authorized and nothing is relayed", async () => {
      const { demo, setChanged } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
      const step = await within(await settledDialog()).findByTestId("payment-method-step");
      const confirm = within(step).getByRole("button", { name: "Buy" });
      await waitFor(() => expect(confirm).toBeEnabled());
      await act(async () => fireEvent.click(confirm));
      const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
      setChanged(true);
      await act(async () => fireEvent.click(approve));
      await waitFor(() => expect(screen.queryByTestId("authorize-step-action")).toBeNull());
      await act(async () => {
        await new Promise((r) => setTimeout(r, 50));
      });
      expect(screen.queryByTestId("buy-modal-complete")).toBeNull();
      expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
      expect(demo.relay.posts).toHaveLength(0);
      // It ends on the failure panel (the dialog drawn again after the approval step), and its Try again leads back to a
      // step whose Buy stays off.
      const shown = screen.getByTestId("buy-modal");
      expect(within(shown).getByTestId("buy-error")).toBeTruthy();
      fireEvent.click(within(shown).getByRole("button", { name: "Try again" }));
      const again = await screen.findByTestId("payment-method-step");
      expect(within(again).getByRole("button", { name: "Buy" })).toBeDisabled();
      expect(screen.getByTestId("purchase-changed")).toBeTruthy();
    });
  });

  it("a Credits balance that can't be read is a dash in the head, never a 0 nor an amount read out", async () => {
    renderBuy({ session: "web2", handlers: { userCredits: () => ({ status: 503, body: { error: "unavailable" } }) } });
    const dialog = await screen.findByTestId("buy-modal");
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-balance")).toHaveTextContent(/^My Credits Balance:—$/));
    expect(within(dialog).getByTestId("buy-modal-balance").querySelector(".shop-sr")).toBeNull();
  });

  it("short on Credits with no MANA to pay: Buy Credits and Item, the shortfall, the packs that finish it, and Stripe", async () => {
    const { demo, opened, lineId } = renderBuy({ session: "web2", balanceCents: 30 });
    const dialog = await settledDialog();
    expect(within(dialog).getByRole("heading", { name: /^Buy Credits and Item — / })).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-balance")).toHaveTextContent("My Credits Balance:3");
    expect(within(dialog).getByTestId("buy-modal-balance").querySelector(".shop-sr")).toHaveTextContent(/^3 Credits$/);
    // 115 cents against 30: 85 short, 9 whole Credits.
    expect(within(dialog).getByTestId("buy-modal-insufficient")).toHaveTextContent("Insufficient Funds. You will need to buy 9 Credits to purchase this item. Learn More");
    expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("Rainbow Hat");
    const packs = within(dialog).getAllByTestId("credit-pack");
    expect(packs.map((p) => p.textContent)).toEqual(["40($5.99)", "100($11.99)", "260($29.99)", "540($59.99)"]);
    // The cheapest pack that finishes the purchase is picked, and the total follows the pick.
    expect(packs[0]).toHaveAttribute("aria-pressed", "true");
    // The total is the orange coin and the pack's Credits, read once with their unit.
    const total = () => within(dialog).getByTestId("topup-total-credits");
    expect(within(total()).getByText("40", { selector: "[aria-hidden]" })).toBeTruthy();
    expect(total().querySelectorAll(".shop-sr")).toHaveLength(1);
    expect(total().querySelector(".shop-sr")).toHaveTextContent(/^40 Credits$/);
    expect((total().querySelector("img") as HTMLImageElement).src).toMatch(/credits-coin/);
    fireEvent.click(packs[1]!);
    expect(within(total()).getByText("100", { selector: "[aria-hidden]" })).toBeTruthy();
    expect(total().querySelector(".shop-sr")).toHaveTextContent(/^100 Credits$/);
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    await waitFor(() => expect(opened).toEqual(["https://checkout.stripe.com/c/pay/demo"]));
    expect(demo.shop.log.find((r) => r.name === "createPackOrder")?.body).toMatchObject({ packId: "pack_10" });
    // Back from Stripe, the credits page sends the buyer to this item for this order's grant, where this tab's record of
    // what they confirmed (this line, 12 Credits, bound to the order) lets the dialog finish.
    expect(takeTopUpReturn(Date.now(), "order-pack_10")?.path).toBe(`${PATH}?buy=resume`);
    expect(takeBuyNowReturn(PATH, BOOK.buyer, "order-pack_10")).toMatchObject({ lineId, credits: 12, orderId: "order-pack_10" });
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("short on Credits with the node's card switch off: the shortfall and why, no packs and no Buy", async () => {
    const { demo } = renderBuy({ session: "web2", balanceCents: 30, cardPurchases: "paused" });
    const dialog = await settledDialog();
    expect(within(dialog).getByTestId("buy-modal-insufficient")).toHaveTextContent("Insufficient Funds. You will need to buy 9 Credits to purchase this item. Buying Credits by card is paused for now.");
    expect(within(dialog).getByTestId("buy-modal-card-closed")).toHaveAttribute("data-card", "paused");
    expect(within(dialog).queryAllByTestId("credit-pack")).toHaveLength(0);
    expect(within(dialog).queryByTestId("buy-modal-topup")).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "createPackOrder")).toBe(false);
  });

  it("short on Credits, the switch closed after the dialog read it: the node's refusal says why", async () => {
    const refused = { status: 403, body: { ok: false, message: "card purchases are paused", code: "CARD_PURCHASES_PAUSED" } };
    const { demo } = renderBuy({ session: "web2", balanceCents: 30, handlers: { createPackOrder: () => refused } });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Buying Credits by card is paused for now.");
    expect(demo.shop.log.filter((r) => r.name === "createPackOrder")).toHaveLength(1);
  });

  it("short on Credits by the page's offer: no pack is bought until the check confirms the shortfall", async () => {
    const check = heldOffers();
    const { demo, line, lineId } = renderBuy({ session: "web2", balanceCents: 30 }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    expect(within(dialog).getByRole("heading", { name: /^Buy Credits and Item — / })).toBeTruthy();
    const topUp = within(dialog).getByTestId("buy-modal-topup");
    expect(topUp).toBeDisabled();
    fireEvent.click(topUp);
    expect(await within(dialog).findByTestId("buy-modal-quoting")).toBeTruthy();
    expect(demo.shop.log.filter((r) => r.name === "createPackOrder")).toHaveLength(0);
    // Still short at the checked price: the packs can be bought.
    await check.answer({ [lineId]: line.seen! });
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-topup")).toBeEnabled());
    expect(within(dialog).queryByTestId("buy-modal-quoting")).toBeNull();
  });

  it("a pack picked during the check that the checked shortfall no longer offers is not bought: the buyer picks again", async () => {
    const check = heldOffers();
    const { demo, line, lineId } = renderBuy({ session: "web2", balanceCents: 30 }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getAllByTestId("credit-pack")[0]!);
    expect(within(dialog).getAllByTestId("credit-pack")[0]).toHaveAttribute("aria-pressed", "true");
    // The checked price leaves 57 Credits short: the 40-Credit pack the buyer picked is no longer offered.
    const seen = line.seen!;
    await check.answer({ [lineId]: { ...seen, quotes: seen.quotes.map((q) => (q.method === "credits" ? { ...q, quoted: usdCents(600) } : q)) } });
    await waitFor(() => expect(within(dialog).getAllByTestId("credit-pack").map((p) => p.textContent)).toEqual(["100($11.99)", "260($29.99)", "540($59.99)"]));
    expect(within(dialog).getAllByTestId("credit-pack").some((p) => p.getAttribute("aria-pressed") === "true")).toBe(false);
    const topUp = within(dialog).getByTestId("buy-modal-topup");
    expect(topUp).toBeDisabled();
    fireEvent.click(topUp);
    expect(demo.shop.log.filter((r) => r.name === "createPackOrder")).toHaveLength(0);

    fireEvent.click(within(dialog).getAllByTestId("credit-pack")[0]!);
    expect(within(dialog).getByTestId("buy-modal-topup")).toBeEnabled();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    await waitFor(() => expect(demo.shop.log.filter((r) => r.name === "createPackOrder").map((r) => r.body)).toEqual([expect.objectContaining({ packId: "pack_10" })]));
  });

  it("short by the page's offer but not at the checked price: the dialog turns to Buy, no pack offered", async () => {
    const check = heldOffers();
    const { demo, line, lineId } = renderBuy({ session: "web2", balanceCents: 30 }, { seenAt: Date.now(), tweak: (d) => void (d.services.fetchOffers = check.fetchOffers) });
    const dialog = await settledDialog();
    expect(within(dialog).getByTestId("buy-modal-topup")).toBeDisabled();
    const seen = line.seen!;
    await check.answer({ [lineId]: { ...seen, quotes: seen.quotes.map((q) => (q.method === "credits" ? { ...q, quoted: usdCents(25) } : q)) } });
    await waitFor(() => expect(within(dialog).getByTestId("buy-modal-buy")).toBeEnabled());
    expect(within(dialog).queryByTestId("buy-modal-topup")).toBeNull();
    expect(demo.shop.log.filter((r) => r.name === "createPackOrder")).toHaveLength(0);
  });

  it("focus stays where the buyer put it while the dialog re-renders: ticking MANA keeps it on that row", async () => {
    renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
    const dialog = await settledDialog();
    const mana = within(await within(dialog).findByTestId("payment-method-step")).getByRole("checkbox", { name: /^Polygon MANA/ });
    mana.focus();
    fireEvent.click(mana);
    // The pick re-prices the line: the dialog renders again, more than once.
    await waitFor(() => expect(within(screen.getByTestId("payment-method-step")).getByRole("button", { name: "Buy" })).toBeEnabled());
    expect(document.activeElement).toBe(mana);
  });

  it("under StrictMode the pack checkout still opens", async () => {
    const { opened } = renderBuy({ session: "web2", balanceCents: 30 }, { strict: true });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    await waitFor(() => expect(opened).toEqual(["https://checkout.stripe.com/c/pay/demo"]));
  });

  it("a listing that changes while the pack checkout is being created: the late answer opens nothing, drops the hand-off, and frees the button", async () => {
    let answer = () => {};
    let asked = false;
    const { opened, setChanged } = renderBuy({
      session: "web2",
      balanceCents: 30,
      handlers: {
        createPackOrder: () =>
          new Promise((r) => {
            asked = true;
            answer = () => r({ orderId: "order-late", url: "https://checkout.stripe.com/c/pay/late" });
          }),
      },
    });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    // The hand-off left before the order was asked for; the order is out.
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).not.toBeNull();
    await waitFor(() => expect(asked).toBe(true));
    setChanged(true);
    await act(async () => {
      answer();
      await new Promise((r) => setTimeout(r, 20));
    });
    expect(opened).toEqual([]);
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
    expect(takeTopUpReturn()).toBeNull();
    expect(takeBuyNowReturn(PATH, BOOK.buyer, "order-late")).toBeNull();
    // Not stuck on "working": the dialog says why, and its button waits for the listing.
    expect(within(screen.getByTestId("buy-modal")).getByTestId("purchase-changed")).toBeTruthy();
    expect(within(screen.getByTestId("buy-modal")).getByTestId("buy-modal-topup")).toBeDisabled();
  });

  it("closed while the pack checkout is being created: it never leaves, and drops the hand-off", async () => {
    let answer = () => {};
    const { opened, closed } = renderBuy({
      session: "web2",
      balanceCents: 30,
      handlers: { createPackOrder: () => new Promise((r) => (answer = () => r({ orderId: "order-late", url: "https://checkout.stripe.com/c/pay/late" }))) },
    });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(closed()).toBe(1);
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
    expect(takeTopUpReturn()).toBeNull();
    await act(async () => answer());
    expect(opened).toEqual([]);
  });

  it("enough Credits: Buy Item, and Buy settles through the cart's checkout without touching the buyer's cart", async () => {
    const { demo } = renderBuy({ session: "web2" });
    const dialog = await settledDialog();
    expect(within(dialog).getByRole("heading", { name: /^Buy Item — / })).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-asset")).toHaveTextContent("Rainbow Hat");
    expect(within(dialog).queryByTestId("payment-method-step")).toBeNull();
    await pressBuy(dialog);
    expect(await within(dialog).findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toHaveTextContent("Your purchase was successful! You can find your item in the My Items tab.");
    expect(within(dialog).getByRole("heading", { name: /^Purchase complete! — / })).toBeTruthy();
    const auth = authorizations(demo)[0]!;
    expect((auth.body as { items: { usdPriceCents: number }[] }).items).toEqual([expect.objectContaining({ usdPriceCents: 115 })]);
    expect(demo.cart.getSnapshot().lines).toEqual([]);
    expect(demo.cart.getSnapshot().checkout).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "My items" }));
    expect(await screen.findByText("MY ITEMS")).toBeTruthy();
  });

  it("under StrictMode the item is bought once, one unit", async () => {
    const { demo } = renderBuy({ session: "web2" }, { strict: true });
    const dialog = await settledDialog();
    await pressBuy(dialog);
    await within(dialog).findByTestId("buy-modal-complete", undefined, { timeout: 5000 });
    expect(authorizations(demo)).toHaveLength(1);
    expect((authorizations(demo)[0]!.body as { items: unknown[] }).items).toHaveLength(1);
  });

  it("a buyer holding MANA chooses how to pay on upstream's step: the Credits ticked first, both balances, each row's amount", async () => {
    renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    // The dialog's own header holds the title, the Credits balance and Close (Figma item-mana): the step draws neither.
    expect(within(dialog).getByRole("heading", { name: "Buy Item — Rainbow Hat" })).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-balance")).toHaveTextContent(/^My Credits Balance:/);
    expect(within(dialog).getAllByRole("heading")).toHaveLength(1);
    expect(within(dialog).getAllByRole("button", { name: "Close" })).toHaveLength(1);
    expect(within(step).getByTestId("payment-method-asset")).toHaveTextContent("Rainbow Hat");
    const credits = within(step).getByRole("checkbox", { name: /^Credits/ });
    const mana = within(step).getByRole("checkbox", { name: /^Polygon MANA/ });
    expect(credits).toHaveAttribute("aria-checked", "true");
    expect(mana).toHaveAttribute("aria-checked", "false");
    expect(credits).toHaveTextContent("CreditsCredits Balance:10K12");
    expect(mana).toHaveTextContent("Polygon MANAMana Balance:1,0002.3");
    await waitFor(() => expect(within(step).getByRole("button", { name: "Buy" })).toBeEnabled());
  });

  it("MANA ticked alone pays in MANA: the line's method follows the ticks and no Credit is authorized", async () => {
    const { demo } = renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Credits/ }));
    // Nothing ticked: nothing to pay with.
    expect(within(step).getByRole("button", { name: "Buy" })).toBeDisabled();
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
    expect(within(step).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "true");
    expect(demo.cart.getSnapshot().lines).toEqual([]);
    const confirm = within(step).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    // A self-custody wallet approves the MANA spend first, then the purchase settles in MANA.
    const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
    await act(async () => fireEvent.click(approve));
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    // Focus came back into the dialog from the approval step.
    expect(document.activeElement).toBe(screen.getByTestId("buy-modal"));
    // Paid, and not with a Credit: the purchase went out (relayed or from the wallet) with none authorized.
    expect(demo.relay.posts.length + demo.wallet.sent.length).toBeGreaterThan(0);
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("MANA too short to pay stays on the step, disabled, saying so; the Credits still pay", async () => {
    renderBuy({ session: "web3" }, { tweak: holdMana(1n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    const mana = within(step).getByRole("checkbox", { name: /^Polygon MANA/ });
    // Disabled, but reachable: its reason is what a keyboard or screen reader user lands on.
    expect(mana).toHaveAttribute("aria-disabled", "true");
    expect(mana).not.toBeDisabled();
    expect(mana).toHaveAccessibleName(/Not enough MANA/);
    fireEvent.click(mana);
    expect(mana).toHaveAttribute("aria-checked", "false");
    expect(within(step).getByRole("checkbox", { name: /^Credits/ })).toHaveAttribute("aria-checked", "true");
    await waitFor(() => expect(within(step).getByRole("button", { name: "Buy" })).toBeEnabled());
  });

  it("short on Credits, with MANA that covers only the rest: both are ticked, and the split settles in the dialog", async () => {
    // 2 MANA: not the 2.3 the item costs, but more than the 1.7 left once the 3 Credits are spent.
    const { demo } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    // The Credits do not pay alone, so both are ticked: the split, each row stating its own leg.
    expect(within(step).getByRole("checkbox", { name: /^Credits/ })).toHaveAttribute("aria-checked", "true");
    expect(within(step).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "true");
    expect(within(step).getByTestId("pay-with-credits-amount")).toHaveTextContent("3");
    expect(within(step).getByTestId("pay-with-mana-amount")).toHaveTextContent("1.7");
    const confirm = within(step).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    // The manager's MANA allowance first, on the dialog's own approval step, then one credit and one transaction.
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 })));
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(screen.getByRole("heading", { name: /^Purchase complete! — / })).toBeTruthy();
    const single = demo.shop.log.filter((r) => r.name === "authorizeCredit");
    expect(single).toHaveLength(1);
    // The whole price is what the node checks; the credit is for the 3 Credits alone.
    expect(single[0]!.body).toMatchObject({ usdPriceCents: 115, creditsCents: 30 });
    expect(authorizations(demo)).toHaveLength(0);
    expect(demo.relay.posts.length).toBeGreaterThan(0);
    // The manager is approved exactly the 1.7 MANA shown, never an unlimited allowance.
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toEqual([{ owner: BOOK.buyer.toLowerCase(), spender: manager, amount: 17n * 10n ** 17n }]);
  });

  it("Buy now offers the split only while the page's rollout says so; off, short Credits are a top-up", async () => {
    // Without the tests' switch: only the page's rollout (`dapps-shop-credits-mana-split`) can offer it.
    undoSplit();
    const offered = async (flags: Record<string, boolean>) => {
      primeRemoteFlags(flags);
      renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
      const dialog = await settledDialog();
      const phase = dialog.querySelector("[data-phase]")?.getAttribute("data-phase");
      const step = within(dialog).queryByTestId("payment-method-step");
      const ticked = (name: RegExp) => (step ? within(step).queryByRole("checkbox", { name })?.getAttribute("aria-checked") === "true" : false);
      const both = ticked(/^Credits/) && ticked(/^Polygon MANA/);
      cleanup();
      resetBuyNowCarts();
      return { phase, both };
    };
    try {
      expect(await offered({})).toEqual({ phase: "nofunds", both: false });
      expect(await offered({ "dapps-shop-credits-mana-split": false })).toEqual({ phase: "nofunds", both: false });
      expect(await offered({ "dapps-shop-credits-mana-split": true })).toEqual({ phase: "ready", both: true });
    } finally {
      primeRemoteFlags(null);
    }
  });

  it("the split with the wallet on another account: Buy waits, and the step says why with the cart's way back", async () => {
    let switched = 0;
    renderBuy(
      { session: "web3", balanceCents: 30, walletAccount: "0x00000000000000000000000000000000000000b2", handlers: { authorizeCredit: singleCredit } },
      { tweak: (d) => { holdMana(2n * 10n ** 18n)(d); d.host.onSwitchAccount = () => void (switched += 1); } },
    );
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    expect(within(step).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "true");
    const held = await within(step).findByTestId("buy-modal-held");
    expect(held).toHaveTextContent("Your wallet is on another account than the one you're signed in with.");
    expect(within(step).getByRole("button", { name: "Buy" })).toBeDisabled();
    fireEvent.click(within(held).getByRole("button", { name: "Sign in with this wallet" }));
    expect(switched).toBe(1);
  });

  it("with both able to pay alone, ticking MANA moves the pick to it instead of leaving both ticked over a dead Buy", async () => {
    renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
    expect(within(step).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "true");
    expect(within(step).getByRole("checkbox", { name: /^Credits/ })).toHaveAttribute("aria-checked", "false");
    await waitFor(() => expect(within(step).getByRole("button", { name: "Buy" })).toBeEnabled());
  });

  it("MANA picked and then the Credits again: the line goes back to the Credits, which pay", async () => {
    const { demo } = renderBuy({ session: "web3" }, { tweak: holdMana(10n ** 21n) });
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    const buy = within(step).getByRole("button", { name: "Buy" });
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
    await waitFor(() => expect(buy).toBeEnabled());
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Credits/ }));
    expect(within(step).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "false");
    const confirm = within(step).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(authorizations(demo)).toHaveLength(1);
  });

  it("a split held back by another item's purchase names that item, with a link to its page, and asks for nothing", async () => {
    const { demo, line } = renderBuy(
      { session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } },
      { tweak: holdMana(2n * 10n ** 18n), routes: { "/shop/item/:contract/:itemId": <p>THE OTHER ITEM'S PAGE</p> } },
    );
    // Another item's split, from another tab, its credit still spendable.
    const other = splitHoldLine({ ...line.asset, contract: evmAddress(`0x${"ab".repeat(20)}`) });
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${other}`,
      JSON.stringify({ at: Date.now(), attempt: "another", txHash: null, chainId: 137, creditId: `0x${"0f".repeat(32)}`, creditExpiresAt: Math.floor(Date.now() / 1000) + 300, itemName: "Neon Visor" }),
    );
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    expect(await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 })).toHaveTextContent("Your purchase of Neon Visor with Credits and MANA is still confirming.");
    const itemId = line.asset.token.kind === "item" ? line.asset.token.itemId : "";
    expect(within(dialog).getByTestId("buy-error-link")).toHaveTextContent("Open Neon Visor");
    expect(within(dialog).getByTestId("buy-error-link")).toHaveAttribute("href", `/shop/item/0x${"ab".repeat(20)}/${itemId}`);
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    // It opens that page within the Shop.
    await act(async () => fireEvent.click(within(dialog).getByTestId("buy-error-link")));
    expect(await screen.findByText("THE OTHER ITEM'S PAGE")).toBeTruthy();
  });

  it("during the split's MANA approval nothing closes the dialog: not Escape, not a close; only the approval's own Cancel", async () => {
    const { demo, closed } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
    fireEvent.keyDown(screen.getByTestId("authorize-step-action"), { key: "Escape" });
    expect(closed()).toBe(0);
    expect(screen.getByTestId("authorize-step-action")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: /cancel/i }));
    expect(await screen.findByTestId("buy-error")).toHaveTextContent("MANA spending was not approved, so nothing was bought.");
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
  });

  it("an approval signed after the dialog is gone is neither recorded nor sent, and nothing is bought", async () => {
    const { demo, unmount } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    // The wallet holds its signature until the dialog is gone.
    let sign!: () => void;
    const signing = new Promise<void>((resolve) => (sign = resolve));
    const request = demo.wallet.request.bind(demo.wallet);
    let asked = 0;
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method === "eth_signTypedData_v4") {
        asked++;
        await signing;
      }
      return request(args);
    }) as typeof demo.wallet.request;
    await act(async () => fireEvent.click(confirm));
    fireEvent.click(await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 }));
    await waitFor(() => expect(asked).toBe(1), { timeout: 5000 });
    unmount();
    // The wallet signs once the dialog is gone: that approval goes no further, and no grant is left to reconcile.
    await act(async () => {
      sign();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toEqual([]);
    expect(demo.chain.allowances.get(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`) ?? 0n).toBe(0n);
    expect(Object.keys(localStorage).filter((k) => k.startsWith("dcl-shop-exact-grant:"))).toEqual([]);
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
  });

  it("a split still being confirmed says so, with a Check again that reads its receipt, and can be closed", async () => {
    const { closed } = renderBuy(
      { session: "web3", balanceCents: 30, confirm: "none", handlers: { authorizeCredit: singleCredit } },
      { tweak: holdMana(2n * 10n ** 18n) },
    );
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 })));
    const pending = await within(screen.getByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 8000 });
    expect(pending).toHaveTextContent("Your purchase is still being confirmed.");
    expect(within(pending).getByRole("button", { name: "Check again" })).toBeEnabled();
    fireEvent.click(within(pending).getByRole("button", { name: "Close" }));
    expect(closed()).toBe(1);
  });

  it("a split on a price the review found changed: the first press agrees to the new price and starts nothing", async () => {
    const { demo } = renderBuy(
      { session: "web3", balanceCents: 30, offers: "repriced", handlers: { authorizeCredit: singleCredit } },
      { tweak: holdMana(2n * 10n ** 18n) },
    );
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    expect(await within(step).findByTestId("price-changed")).toBeTruthy();
    const confirm = within(step).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    // Agreed: the notice goes, the step stays, and Buy is there for the press that pays (the demo's chain keeps the
    // old price, so the payment itself is the other split tests').
    await waitFor(() => expect(within(screen.getByTestId("payment-method-step")).queryByTestId("price-changed")).toBeNull());
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    await waitFor(() => expect(within(screen.getByTestId("payment-method-step")).getByRole("button", { name: "Buy" })).toBeEnabled());
  });

  async function sendSplitThatStaysPending() {
    const first = renderBuy(
      { session: "web3", balanceCents: 30, confirm: "none", handlers: { authorizeCredit: singleCredit } },
      { tweak: holdMana(2n * 10n ** 18n) },
    );
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 })));
    await within(screen.getByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 8000 });
    const sent = readSplitHold(BOOK.buyer, first.holdLine);
    expect(sent?.txHash).toBeTruthy();
    expect(sent?.creditId).toBeTruthy();
    // The relayed transaction the chain carries for it, which a dialog opened later reads to tell it is this split.
    const tx = first.demo.chain.transactions.get(sent!.txHash!.toLowerCase())!;
    expect(tx).toBeTruthy();
    first.unmount();
    resetBuyNowCarts();
    return { ...sent!, lineId: first.holdLine, tx };
  }
  /** The chain a dialog opened later reads: the split's own transaction, mined as `status`. */
  const mined = (demo: ReturnType<typeof createDemo>, sent: Awaited<ReturnType<typeof sendSplitThatStaysPending>>, status: "success" | "reverted") => {
    demo.chain.transactions.set(sent.txHash!.toLowerCase(), sent.tx);
    demo.chain.receipts.set(sent.txHash!.toLowerCase(), status);
  };

  it("a split still confirming is remembered: opened again, the dialog shows it confirming and offers no second one", async () => {
    const sent = await sendSplitThatStaysPending();
    renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const again = await screen.findByTestId("buy-modal");
    const pending = await within(again).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    expect(pending).toHaveTextContent("Your purchase is still being confirmed.");
    expect(within(again).queryByTestId("payment-method-step")).toBeNull();
    // Not confirmed yet: Check again reads no receipt and leaves it confirming, still held.
    await act(async () => fireEvent.click(within(pending).getByRole("button", { name: "Check again" })));
    expect(within(again).getByTestId("buy-modal-pending")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, sent.lineId)).not.toBeNull();
  });

  it("Check again on a remembered split reads its receipt: confirmed completes it and releases the item", async () => {
    const sent = await sendSplitThatStaysPending();
    const { demo, holdLine: lineId } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const pending = await within(await screen.findByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    mined(demo, sent, "success");
    await act(async () => fireEvent.click(within(pending).getByRole("button", { name: "Check again" })));
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, lineId)).toBeNull();
  });

  it("a split that provably sent nothing, whose record the storage keeps, says what happened beside the notice: never that it is still being confirmed", async () => {
    const { demo } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    // The relay refuses it as not sent, and the buyer declines it in the wallet: nothing left.
    demo.relay.state.mode = "refuse";
    demo.wallet.next = "reject";
    const removeItem = Storage.prototype.removeItem;
    const stuck = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
    });
    try {
      const dialog = await settledDialog();
      const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
      await waitFor(() => expect(confirm).toBeEnabled());
      await act(async () => fireEvent.click(confirm));
      const pending = await within(screen.getByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
      expect(pending).toHaveTextContent("You cancelled the request in your wallet. Nothing was charged.");
      expect(pending).not.toHaveTextContent("Your purchase is still being confirmed");
      expect(screen.getByTestId("buy-modal-check-notice")).toHaveTextContent("This browser couldn't update its record of this purchase. Check again in a moment.");
    } finally {
      stuck.mockRestore();
    }
  });

  it("Check again on a remembered split whose own bytes reverted keeps it held, no credit retired, until the node settles its credit", async () => {
    const sent = await sendSplitThatStaysPending();
    const listed: { status: "PENDING" | "SETTLED"; txHash: string | null } = { status: "PENDING", txHash: null };
    const userPurchases = () => ({ purchases: [{ id: `${sent.creditId}:0`, status: listed.status, usdCents: 30, createdAt: 1, txHash: listed.txHash }], total: 1 });
    const { demo, holdLine: lineId } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit, userPurchases } }, { tweak: holdMana(2n * 10n ** 18n) });
    const modal = await screen.findByTestId("buy-modal");
    const pending = await within(modal).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    mined(demo, sent, "reverted");
    await act(async () => fireEvent.click(within(pending).getByRole("button", { name: "Check again" })));
    // That invocation failed, but a sibling of the same terms may have run: still confirming, its credit not given back.
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    expect(within(modal).getByTestId("buy-modal-pending")).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, lineId)).not.toBeNull();
    // One had: the node settles the credit by it, and Check again completes the purchase.
    const sibling = `0x${"ab".repeat(32)}`;
    demo.chain.transactions.set(sibling, sent.tx);
    demo.chain.receipts.set(sibling, "success");
    Object.assign(listed, { status: "SETTLED", txHash: sibling });
    const again = within(within(modal).getByTestId("buy-modal-pending")).getByRole("button", { name: "Check again" });
    await waitFor(() => expect(again).toBeEnabled());
    await act(async () => fireEvent.click(again));
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, lineId)).toBeNull();
  });

  it("past the hold, Check again still reads the receipt: a split that mined meanwhile completes, never offered again", async () => {
    const sent = await sendSplitThatStaysPending();
    const { demo } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const pending = await within(await screen.findByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    mined(demo, sent, "success");
    const later = Date.now() + SPLIT_HOLD_MS + 1;
    const clock = vi.spyOn(Date, "now").mockReturnValue(later);
    try {
      await act(async () => fireEvent.click(within(pending).getByRole("button", { name: "Check again" })));
      expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    } finally {
      clock.mockRestore();
    }
  });

  it("past the hold with no receipt, time lets nothing go: the node's record of its credit does, once that credit has expired", async () => {
    const sent = await sendSplitThatStaysPending();
    const listed: { status: "PENDING" | "EXPIRED" | null } = { status: null };
    const userPurchases = () => ({
      purchases: listed.status ? [{ id: `${sent.creditId}:0`, status: listed.status, usdCents: 30, createdAt: 1, txHash: null }] : [],
      total: listed.status ? 1 : 0,
    });
    const { demo, holdLine: lineId } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit, userPurchases } }, { tweak: holdMana(2n * 10n ** 18n) });
    const modal = await screen.findByTestId("buy-modal");
    await within(modal).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    const checkAgain = async () => {
      await act(async () => fireEvent.click(within(screen.getByTestId("buy-modal-pending")).getByRole("button", { name: "Check again" })));
      // Done reading once the button is back on.
      await waitFor(() => expect(within(screen.getByTestId("buy-modal-pending")).getByRole("button", { name: "Check again" })).toBeEnabled());
    };
    const clock = vi.spyOn(Date, "now").mockReturnValue(Math.max(Date.now() + SPLIT_HOLD_MS, sent.creditExpiresAt! * 1000) + 1);
    try {
      // Not mined, and its credit not listed, then still reserved: nothing says what became of it, so it stays held.
      await checkAgain();
      expect(within(modal).getByTestId("buy-modal-pending")).toBeTruthy();
      listed.status = "PENDING";
      await checkAgain();
      expect(within(modal).getByTestId("buy-modal-pending")).toBeTruthy();
      expect(readSplitHold(BOOK.buyer, lineId)).not.toBeNull();
      // Released unspent: seen so first (still held, and said), then let go once that has lasted the whole grace.
      listed.status = "EXPIRED";
      await checkAgain();
      expect(within(modal).getByTestId("buy-modal-check-notice")).toHaveTextContent(/expired unspent/);
      expect(readSplitHold(BOOK.buyer, lineId)).not.toBeNull();
      clock.mockReturnValue(Math.max(Date.now() + SPLIT_HOLD_MS, sent.creditExpiresAt! * 1000) + SPLIT_EXPIRY_CONFIRM_MS + 2);
      await act(async () => fireEvent.click(within(screen.getByTestId("buy-modal-pending")).getByRole("button", { name: "Check again" })));
      expect(await within(modal).findByTestId("payment-method-step", undefined, { timeout: 5000 })).toBeTruthy();
      expect(demo.shop.log.filter((r) => r.name === "userPurchases").length).toBeGreaterThanOrEqual(4);
    } finally {
      clock.mockRestore();
    }
  });

  it("a split held without a transaction to read shows it confirming with Check again off, until the hold runs out", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const { holdLine: lineId } = renderBuy({ session: "web2" });
      cleanup();
      resetBuyNowCarts();
      // The first format's record: a bare timestamp, no hash.
      localStorage.setItem(`dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${lineId}`, String(Date.now()));
      renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
      const pending = await within(await screen.findByTestId("buy-modal")).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
      expect(within(pending).getByRole("button", { name: "Check again" })).toBeDisabled();
      // The hold runs out while the dialog is open: Check again comes on and lets the item go.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(SPLIT_HOLD_MS + 10);
      });
      const check = within(screen.getByTestId("buy-modal-pending")).getByRole("button", { name: "Check again" });
      expect(check).toBeEnabled();
      await act(async () => fireEvent.click(check));
      expect(await within(screen.getByTestId("buy-modal")).findByTestId("payment-method-step", undefined, { timeout: 5000 })).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("MANA picked, failed, and Try again: the step comes back with MANA still ticked", async () => {
    const { demo } = renderBuy(
      { session: "web3" },
      {
        tweak: (d) => {
          holdMana(10n ** 21n)(d);
          // MANA already approved for the store, so the purchase itself is what the wallet declines.
          d.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${BOOK.store.contract.toLowerCase()}`, 10n ** 21n);
        },
      },
    );
    const dialog = await settledDialog();
    const step = await within(dialog).findByTestId("payment-method-step");
    fireEvent.click(within(step).getByRole("checkbox", { name: /^Polygon MANA/ }));
    const buy = within(step).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(buy).toBeEnabled());
    demo.wallet.next = "reject";
    await act(async () => fireEvent.click(buy));
    const failed = await within(screen.getByTestId("buy-modal")).findByTestId("buy-error", undefined, { timeout: 8000 });
    fireEvent.click(within(failed.parentElement!).getByRole("button", { name: "Try again" }));
    const back = await within(screen.getByTestId("buy-modal")).findByTestId("payment-method-step", undefined, { timeout: 5000 });
    expect(within(back).getByRole("checkbox", { name: /^Polygon MANA/ })).toHaveAttribute("aria-checked", "true");
    expect(within(back).getByRole("checkbox", { name: /^Credits/ })).toHaveAttribute("aria-checked", "false");
  });

  it("a split the wallet declines ends on the failure panel, and Try again goes back to the step", async () => {
    const { demo } = renderBuy({ session: "web3", balanceCents: 30, handlers: { authorizeCredit: singleCredit } }, { tweak: holdMana(2n * 10n ** 18n) });
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    demo.wallet.next = "reject";
    const dialog = await settledDialog();
    const confirm = within(await within(dialog).findByTestId("payment-method-step")).getByRole("button", { name: "Buy" });
    await waitFor(() => expect(confirm).toBeEnabled());
    await act(async () => fireEvent.click(confirm));
    expect(await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 })).toHaveTextContent("You cancelled the request in your wallet. Nothing was charged.");
    // The credit it held is released.
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    expect(await within(dialog).findByTestId("payment-method-step")).toBeTruthy();
  });

  it("back from a top-up it finishes on its own, at the price the buyer confirmed, and hands the resume back", async () => {
    let used = 0;
    const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 12 }, onResumeUsed: () => (used += 1) });
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(authorizations(demo)).toHaveLength(1);
    // The page drops it on this call, so a dialog mounted again (an account switched back, a sign-in) never reuses it.
    expect(used).toBe(1);
  });

  it("a purchase still settling survives the dialog and a reload: opened again it shows that one, and Buy is gone", async () => {
    const first = renderBuy({ session: "web2", confirm: "none" });
    const dialog = await settledDialog();
    await pressBuy(dialog);
    await within(dialog).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    first.unmount();
    // A reload: the dialogs' carts are gone from memory, their session storage is not.
    resetBuyNowCarts();
    render(
      <DemoShell demo={first.demo} path={PATH}>
        <BuyModal line={first.line} returnPath={PATH} onClose={() => {}} />
      </DemoShell>,
    );
    const again = await screen.findByTestId("buy-modal");
    expect(await within(again).findByTestId("buy-modal-pending", undefined, { timeout: 5000 })).toBeTruthy();
    expect(within(again).queryByTestId("buy-modal-buy")).toBeNull();
    expect(authorizations(first.demo)).toHaveLength(1);
  });

  it("gone any other way while the pack checkout is being created, it drops the hand-off too", async () => {
    const { unmount } = renderBuy({ session: "web2", balanceCents: 30, handlers: { createPackOrder: () => new Promise(() => {}) } });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).not.toBeNull();
    unmount();
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
    expect(takeTopUpReturn()).toBeNull();
  });

  it("back from a top-up at a higher price, it shows the new price and waits for a press", async () => {
    const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 10 } });
    const dialog = await settledDialog();
    expect(within(dialog).getByTestId("price-changed")).toBeTruthy();
    await act(async () => new Promise((r) => setTimeout(r, 50)));
    expect(authorizations(demo)).toHaveLength(0);
    // The press agrees to the price on screen, and that is what is charged.
    await pressBuy(dialog);
    await within(dialog).findByTestId("buy-modal-complete", undefined, { timeout: 5000 });
    expect((authorizations(demo)[0]!.body as { items: { usdPriceCents: number }[] }).items).toEqual([expect.objectContaining({ usdPriceCents: 115 })]);
  });

  it("back from Stripe through the page cache, the pack checkout can be started again", async () => {
    const { opened, unmount } = renderBuy({ session: "web2", balanceCents: 30 });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByTestId("buy-modal-topup"));
    await waitFor(() => expect(opened).toHaveLength(1));
    expect(within(dialog).getByTestId("buy-modal-topup")).toBeDisabled();
    act(() => {
      const shown = new Event("pageshow") as PageTransitionEvent;
      Object.defineProperty(shown, "persisted", { value: true });
      window.dispatchEvent(shown);
    });
    expect(within(dialog).getByTestId("buy-modal-topup")).toBeEnabled();
    // Back on the page, the buyer has not left for Stripe after all: going now drops the hand-off.
    unmount();
    expect(sessionStorage.getItem("dcl-shop-buynow-return:v1")).toBeNull();
  });

  it("back from a top-up at a lower price, it finishes on its own", async () => {
    const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 20 } });
    expect(await screen.findByTestId("buy-modal-complete", undefined, { timeout: 5000 })).toBeTruthy();
    expect(authorizations(demo)).toHaveLength(1);
  });

  it("back from a top-up another account confirmed, it waits for a press", async () => {
    const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 12, account: "0x0000000000000000000000000000000000000002" } });
    await settledDialog();
    await act(async () => new Promise((r) => setTimeout(r, 50)));
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("the higher price stays on screen after the dialog hands the resume back to the page", async () => {
    const { demo, line, lineId } = renderBuy({ session: "web2" }, {});
    cleanup();
    // The page's side: it drops its resume as soon as the dialog reports it used.
    function Page() {
      const [resume, setResume] = useState<{ account: string; lineId: string; credits: number } | null>({ account: BOOK.buyer.toLowerCase(), lineId, credits: 10 });
      return <BuyModal line={line} returnPath={PATH} resume={resume} onResumeUsed={() => setResume(null)} onClose={() => {}} />;
    }
    render(
      <DemoShell demo={demo} path={PATH}>
        <Page />
      </DemoShell>,
    );
    const dialog = await settledDialog();
    await act(async () => new Promise((r) => setTimeout(r, 50)));
    expect(within(dialog).getByTestId("price-changed")).toBeTruthy();
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("a wallet to reconnect: Buy waits, says why, and offers the way back", async () => {
    let connects = 0;
    renderBuy({ session: "web3", noSigner: true }, { tweak: (d) => (d.host.onConnectWallet = () => void (connects += 1)) });
    const dialog = await settledDialog();
    const held = await within(dialog).findByTestId("buy-modal-held");
    expect(held).toHaveTextContent("Connect your wallet again to sign the purchase.");
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
    fireEvent.click(within(held).getByRole("button", { name: "Connect wallet" }));
    expect(connects).toBe(1);
  });

  it("back from a top-up at a higher price with the wallet gone: both the new price and why Buy waits are said", async () => {
    renderBuy({ session: "web3", noSigner: true }, { resume: { credits: 10 } });
    const dialog = await settledDialog();
    expect(await within(dialog).findByTestId("price-changed")).toBeTruthy();
    expect(within(dialog).getByTestId("buy-modal-held")).toHaveTextContent("Connect your wallet again to sign the purchase.");
    expect(within(dialog).getByTestId("buy-modal-buy")).toBeDisabled();
  });

  it("an item sold since the page showed it: the failure panel says so, instead of loading for ever", async () => {
    const { demo } = renderBuy({ session: "web2", offers: "sold" });
    const dialog = await settledDialog();
    expect(within(dialog).getByTestId("buy-error")).toHaveTextContent("This item is no longer available.");
    expect(within(dialog).queryByText(/note on each item/)).toBeNull();
    // Checked again, it is still gone: still said, and nothing was charged.
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(within(dialog).getByTestId("buy-error")).toHaveTextContent("This item is no longer available."));
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("a wallet on another account: says so in the cart's words, with the cart's way back", async () => {
    let switched = 0;
    renderBuy({ session: "web3", walletAccount: "0x00000000000000000000000000000000000000b2" }, { tweak: (d) => (d.host.onSwitchAccount = () => void (switched += 1)) });
    const dialog = await settledDialog();
    const held = await within(dialog).findByTestId("buy-modal-held");
    expect(held).toHaveTextContent("Your wallet switched to another account.");
    fireEvent.click(within(held).getByRole("button", { name: "Sign in with this wallet" }));
    expect(switched).toBe(1);
  });

  it("back from a top-up for another line, it waits for a press", async () => {
    const { demo } = renderBuy({ session: "web2" }, { resume: { credits: 12, lineId: "another-line" } });
    await settledDialog();
    await act(async () => new Promise((r) => setTimeout(r, 50)));
    expect(authorizations(demo)).toHaveLength(0);
  });

  it("never takes the cart's own resume hand-off", async () => {
    sessionStorage.setItem(RESUME_CART_KEY, "1");
    renderBuy({ session: "web2" });
    await settledDialog();
    expect(sessionStorage.getItem(RESUME_CART_KEY)).toBe("1");
  });

  it("a purchase not confirmed yet says so, can be checked again, and can be closed", async () => {
    const { closed } = renderBuy({ session: "web2", confirm: "none" });
    const dialog = await settledDialog();
    await pressBuy(dialog);
    const pending = await within(dialog).findByTestId("buy-modal-pending", undefined, { timeout: 5000 });
    expect(pending).toHaveTextContent("Your purchase is still being confirmed.");
    expect(within(pending).getByRole("button", { name: "Check again" })).toBeTruthy();
    fireEvent.click(within(pending).getByRole("button", { name: "Close" }));
    expect(closed()).toBe(1);
  });

  it("a purchase the relay refuses ends on the cart's failure panel, with a retry and a way out", async () => {
    const { closed } = renderBuy({ session: "web2", relay: "refuse" });
    const dialog = await settledDialog();
    await pressBuy(dialog);
    expect(await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 })).toHaveTextContent("We couldn't complete your purchase this time.");
    expect(within(dialog).getByRole("heading", { name: /^Oops! Something went wrong — / })).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(closed()).toBe(1);
  });

  it("closes from its X, its scrim and Escape while nothing is being paid", async () => {
    const { closed } = renderBuy({ session: "web2" });
    const dialog = await settledDialog();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    fireEvent.keyDown(dialog, { key: "Escape" });
    // A press on the backdrop: on the dialog element, outside its card.
    fireEvent.pointerDown(dialog, { clientX: 10, clientY: 10 });
    fireEvent.click(dialog, { clientX: 10, clientY: 10 });
    expect(closed()).toBe(3);
  });
});

describe("why the split cannot be bought", () => {
  const gone = { kind: "itemsChanged", text: "Some items changed since you added them. See the note on each item." } as const;
  const short = { kind: "creditsShort", text: "Your Credits balance doesn't cover the Credits part of this cart." } as const;
  it("the wallet first, with its way back", () => {
    expect(splitReason("Connect your wallet to pay with Credits and MANA.", false, [gone])).toEqual({ kind: "reconnect", text: "Connect your wallet to pay with Credits and MANA." });
    expect(splitReason("Your wallet is on another account than the one you're signed in with.", true, [])).toMatchObject({ kind: "accountMismatch" });
  });
  it("then the checkout's word on the line itself, never on the Credits the split tops up with MANA", () => {
    expect(splitReason(null, false, [short, gone])).toEqual(gone);
    expect(splitReason(null, false, [short])).toBeNull();
  });
});

describe("the record of a split still confirming", () => {
  const key = (lineId: string) => `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${lineId}`;
  it("holds for fifteen minutes from when it was sent, and never for a time that has not come yet", () => {
    localStorage.setItem(key("line-7"), JSON.stringify({ at: 1_000, txHash: "0xabc", chainId: 137 }));
    expect(readSplitHold(BOOK.buyer, "line-7", 1_000 + SPLIT_HOLD_MS - 1)).toMatchObject({ txHash: "0xabc", chainId: 137 });
    expect(readSplitHold(BOOK.buyer, "line-7", 1_000 + SPLIT_HOLD_MS)).toBeNull();
    // A clock set back after the split was sent does not stretch the hold.
    expect(readSplitHold(BOOK.buyer, "line-7", 999)).toBeNull();
  });
});
