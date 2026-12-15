// @vitest-environment jsdom
import "../../test-setup";
// The credits+MANA rail inside the web3 MANA option (useCombinedBuy), run end to end on the checkout demo's fake node,
// chain and relay: the manager's MANA allowance approved first (exactly the MANA shown), ONE credit authorized at the
// whole price for the credits leg, the MANA gap checked against what was shown, and a declined signature releasing the
// credit. The hook is drawn by a plain harness (Split, below); Buy now's own screens for it are BuyModal.test's.

import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState, type ReactNode } from "react";
import { Link } from "react-router";
import { decodeFunctionData, type Hex } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setSplitPaymentForTests } from "@shop/payment/present";

import { CREDITS_MANAGER_ABI, OFFCHAIN_META_TX_ABI } from "@shop/checkout/chain/abi";

import { requireContracts } from "@dcl/one-ui/apps/shop/checkout/chain/contracts";
import { batchAuthorization, type createFakeLocks, creatorTrade, relayedApproval, splitSaleTransaction, type FakeHandlers } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { encodeExecuteMetaTransaction } from "@dcl/one-ui/apps/shop/checkout/chain/metatx";
import { encodeAuthorizationCall, exactGrantLock, getManaSpendingAuthorization, metaTxTargetFor } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import { webLock } from "@web-core/web-lock";
import { evmAddress } from "@shop/model/address";
import { tokenAsset } from "@shop/model/asset";
import { CHAIN } from "@shop/model/chain";
import { createDemo, demoIdentity, DemoShell } from "../../checkout/demo";
import { usdCents } from "@shop/model/money";
import { presentPayment, type MixedPayment } from "@shop/payment/present";
import { BOOK, creatorOrder, storeMint } from "@shop/payment/fixtures";
import type { ManaWei } from "@shop/model/money";
import type { PurchaseOffer } from "@shop/model/purchase";
import { ASSET_TYPE } from "@dcl/one-ui/apps/shop/checkout/purchase/encoding";
import { SHOP_QUERY_KEYS } from "@shop/checkout/lib/after-purchase";
import { readSplitHold, readSplitHoldRecord, SPLIT_EXPIRY_CONFIRM_MS, SPLIT_HOLD_MS, splitHoldLine, type SplitHold } from "@dcl/one-ui/apps/shop/checkout/purchase/splitHold";
import { splitEnvelope, type SplitSale } from "@dcl/one-ui/apps/shop/checkout/purchase/splitEvidence";
import { registerBoundSigner } from "@shop/market/lib/intentProvider";
import type { CartAddInput } from "@shop/cart/store";
import AuthorizeStep from "../../checkout/components/AuthorizeStep";
import { useCombinedBuy } from "./CombinedBuy";

afterEach(() => {
  sessionStorage.clear();
  localStorage.clear();
});

/**
 * useCombinedBuy's state, drawn as plainly as a test reads it: its phase, what it says, and one control per action. The
 * approval step is the real AuthorizeStep, granted through as the buyer does. As on Buy now (BuyModal), a split sent and
 * not known to be confirmed offers Check again, with its notice, and anything else the start: the hook's `start`
 * refuses a second split on its own (its stored hold), which the tests that press it again prove.
 */
function Split({ line, offer, mixed, changed = false }: { line: CartAddInput; offer: PurchaseOffer; mixed: MixedPayment; changed?: boolean }) {
  const run = useCombinedBuy({ line, offer, mixed, changed });
  const { phase } = run;
  if (phase.kind === "approve") {
    return <AuthorizeStep auth={phase.auth} requiredWei={(run.agreed ?? mixed).manaWei} grant={run.grant} onAuthorized={run.approved} onCancel={run.declined} />;
  }
  const sent = phase.kind === "pending" || (run.remembered && phase.kind === "review");
  return (
    <div data-testid="combined-buy" data-phase={phase.kind} data-busy={String(run.busy)}>
      {phase.kind === "success" ? <p data-testid="combined-success">{phase.txHash ?? "no hash"}</p> : null}
      {sent ? (
        <>
          <p data-testid="combined-sent">{run.unsent ?? "sent"}</p>
          {run.notice ? <p data-testid="combined-check-notice">{run.notice}</p> : null}
          <button type="button" data-testid="combined-check-again" onClick={() => void run.checkAgain()} disabled={run.checking || !run.checkable}>
            Check again
          </button>
        </>
      ) : phase.kind === "success" ? null : (
        <>
          {run.blocked ? <p role="status">{run.blocked}</p> : null}
          {phase.kind === "error" ? <p role="alert">{phase.message}</p> : null}
          {phase.kind === "error" && phase.held ? (
            <Link to={phase.held.href} data-testid="combined-held-item">
              Open {phase.held.name}
            </Link>
          ) : null}
          <button type="button" data-testid="combined-confirm" onClick={() => void run.start()} disabled={!!run.blocked || run.busy}>
            Pay
          </button>
        </>
      )}
    </div>
  );
}

/** The page's query client, as the dialog's own page holds it. */
let pageQueries: QueryClient | null = null;
function QueryProbe() {
  pageQueries = useQueryClient();
  return null;
}

const MANA = 10n ** 18n;

/**
 * Matches the one element that holds `text` whole, where the approval step tells it with MANA's mark before each MANA: the
 * mark splits its words across elements, which a plain text match reads one at a time.
 */
function whole(text: string | RegExp) {
  const holds = (el: Element) => (typeof text === "string" ? el.textContent === text : text.test(el.textContent ?? ""));
  return (_: string, el: Element | null) => !!el && holds(el) && ![...el.children].some(holds);
}

/** The useCredits arguments a relayed CreditsManager meta-transaction carries. */
function relayedUseCredits(body: unknown): { maxCreditedValue: bigint; maxUncreditedValue: bigint } {
  const data = (body as { transactionData: { params: [string, Hex] } }).transactionData.params[1];
  const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data });
  return decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: meta.args[1] as Hex }).args[0] as { maxCreditedValue: bigint; maxUncreditedValue: bigint };
}

/**
 * The node answers a credit for the Credits part (`creditsCents`), worth `value` (1 MANA by default), spendable `expiresIn`
 * s; `handlers` answer the node's other routes.
 */
function setup(signedFor?: string, confirm?: "none" | "reverted", value = MANA, expiresIn?: number, handlers: FakeHandlers = {}, routes?: Record<string, ReactNode>, changed = false) {
  const demo = createDemo({
    session: "web3",
    ...(confirm ? { confirm } : {}),
    handlers: {
      authorizeCredit: ({ body }) => {
        const cents = (body as { creditsCents: number }).creditsCents;
        const one = batchAuthorization([{ usdPriceCents: cents }]);
        const credit = {
          ...one.credit,
          amount: value.toString(),
          availableAmount: value.toString(),
          ...(signedFor ? { contract: signedFor } : {}),
          ...(expiresIn ? { expiresAt: Math.floor(Date.now() / 1000) + expiresIn } : {}),
        };
        return { ...one, credit, maxCreditedValue: value.toString(), usdCents: cents };
      },
      ...handlers,
    },
  });
  const offer = storeMint(demo.session);
  const view = presentPayment(offer, demo.session, { creditsBalance: usdCents(50), report: () => {} });
  const mixed = view.options.find((o) => o.method === "mana")!.mixed as MixedPayment;
  const line = { asset: offer.asset, listing: { acquisition: "store" as const }, display: { name: "Rainbow Hat" } };
  // The page's "moved to another listing", which a test can flip while the dialog is open.
  let setChangedNow: (next: boolean) => void = () => {};
  function Dialog() {
    const [now, set] = useState(changed);
    setChangedNow = set;
    return <Split line={line} offer={offer} mixed={mixed} changed={now} />;
  }
  const shell = () => (
    <DemoShell demo={demo} path="/shop/item/x/7" routes={routes}>
      <QueryProbe />
      <Dialog />
    </DemoShell>
  );
  const shown = render(shell());
  return { demo, mixed, line, shell, unmount: shown.unmount, again: () => render(shell()), setChanged: (next: boolean) => act(() => setChangedNow(next)) };
}


// The split (Credits and MANA together) follows its rollout (`dapps-shop-credits-mana-split`), off unless a render says
// on: these tests cover it as it runs once it is offered.
let undoSplit: () => void = () => {};
beforeEach(() => {
  undoSplit = setSplitPaymentForTests(true);
});
afterEach(() => undoSplit());

describe("buying with Credits and MANA", () => {
  it("approves the Credits manager exactly the MANA shown, authorizes one credit at the whole price for the credits leg, and relays one useCredits", async () => {
    const { demo, mixed } = setup();
    expect(mixed).toMatchObject({ priceCents: 115, credits: 5, creditsCents: 50 });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByRole("dialog", { name: "Approve MANA spending" })).toHaveProperty("tagName", "DIALOG");
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    const auth = demo.shop.log.filter((r) => r.name === "authorizeCredit");
    expect(auth).toHaveLength(1);
    expect(auth[0]!.body).toMatchObject({ usdPriceCents: 115, creditsCents: 50, contractAddress: BOOK.collection, itemId: "7" });
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    expect(demo.relay.posts).toHaveLength(2);
    expect(relayedApproval(demo.relay.posts[0])).toEqual({ owner: BOOK.buyer.toLowerCase(), spender: manager, amount: mixed.manaWei });
    // The 2.3 MANA mint: the 1 MANA credit and the 1.3 MANA gap, each its own cap.
    expect(relayedUseCredits(demo.relay.posts[1])).toMatchObject({ maxCreditedValue: MANA, maxUncreditedValue: (13n * MANA) / 10n });
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
  });

  // A screen that draws the split keeps its start off on a listing the page moved from, and drops an open approval step
  // when the page moves: Buy now's (BuyModal.test, "on a listing the page has moved from, nothing new starts"). Under it,
  // the hook's own review ends with the change, so what was asked before it goes no further (below).
  it("started on a listing the page has since moved from: its approval, pressed, signs nothing, and nothing is authorized or relayed", async () => {
    const { demo } = setup(undefined, undefined, MANA, undefined, {}, undefined, true);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    // The hook still opens its approval step (keeping the start off is the screen's); its review ended before it began.
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toBe(false);
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.wallet.sent).toHaveLength(0);
    expect(screen.queryByTestId("combined-success")).toBeNull();
  });

  it("the approval's own Cancel: nothing is signed, authorized or relayed, it says so, and Pay opens the approval again", async () => {
    const { demo } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await screen.findByTestId("authorize-step-action");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Cancel" })));
    expect(screen.getByTestId("combined-buy")).toHaveAttribute("data-phase", "error");
    expect(screen.getByRole("alert")).toHaveTextContent("MANA spending was not approved, so nothing was bought.");
    expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toBe(false);
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("authorize-step-action")).toBeTruthy();
  });

  it("the page moves to another listing while the approval step is open: its approval, pressed then, signs and sends nothing", async () => {
    const { demo, setChanged } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const authorize = await screen.findByTestId("authorize-step-action");
    setChanged(true);
    await act(async () => fireEvent.click(authorize));
    await act(async () => {
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toBe(false);
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
    expect(screen.queryByTestId("combined-success")).toBeNull();
  });

  /** Waits until the wallet has been asked to sign or send, its prompt held open (`next: "hold"`). */
  const walletAsked = (demo: ReturnType<typeof setup>["demo"]) =>
    waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toBe(true), { timeout: 5000 });

  it("the page moves to another listing after the wallet is asked to sign the approval: the approval and the sale go no further", async () => {
    const { demo, setChanged } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const authorize = await screen.findByTestId("authorize-step-action");
    demo.wallet.next = "hold";
    await act(async () => fireEvent.click(authorize));
    await walletAsked(demo);
    setChanged(true);
    await act(async () => {
      demo.wallet.release();
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.wallet.sent).toHaveLength(0);
    expect(screen.queryByTestId("combined-success")).toBeNull();
  });

  it("the page moves to another listing after the wallet is asked to sign the sale: nothing is relayed, and the credit goes back", async () => {
    const { demo, setChanged } = setup();
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    demo.wallet.next = "hold";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await walletAsked(demo);
    // The credit was asked for before the wallet: the review still stood then.
    expect(demo.shop.log.filter((r) => r.name === "authorizeCredit")).toHaveLength(1);
    setChanged(true);
    await act(async () => {
      demo.wallet.release();
      await new Promise((r) => setTimeout(r, 50));
    });
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.wallet.sent).toHaveLength(0);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    expect(screen.queryByTestId("combined-success")).toBeNull();
  });

  it("a finished purchase has the page read its MANA balance again", async () => {
    setup();
    const balance = [SHOP_QUERY_KEYS.manaBalance, BOOK.buyer.toLowerCase(), 137];
    act(() => void pageQueries!.setQueryData(balance, 10n ** 21n));
    expect(pageQueries!.getQueryState(balance)?.isInvalidated).toBe(false);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(pageQueries!.getQueryState(balance)?.isInvalidated).toBe(true);
  });

  it("a credit below the node's share (which would leave more MANA than shown) is refused, nothing is relayed, and it is released", async () => {
    // A 0.5 MANA credit on the 2.3 MANA mint, where the share is 1 MANA: 1.8 MANA left, above the 1.3 confirmed.
    const { demo } = setup(undefined, undefined, MANA / 2n);
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByRole("alert", {}, { timeout: 5000 })).toHaveTextContent("Nothing was charged.");
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
  });

  it("a listing paid in MANA: the credit is the share of its MANA, the gap the rest, each its own cap (the split vector, 91 wei)", async () => {
    // Quoted 30 cents and 91 MANA wei (the vector's 101 wei after its 10% coupon); 10 cents of Credits held.
    const demo = createDemo({
      session: "web3",
      resolvers: {
        trade: async () => creatorTrade({ received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: "91", extra: "0x", beneficiary: BOOK.creator }] }),
      },
      handlers: {
        authorizeCredit: ({ body }) => {
          const { usdPriceCents, creditsCents } = body as { usdPriceCents: number; creditsCents: number };
          const value = ((91n * BigInt(creditsCents)) / BigInt(usdPriceCents)).toString();
          const one = batchAuthorization([{ usdPriceCents: creditsCents }]);
          return { ...one, credit: { ...one.credit, amount: value, availableAmount: value }, maxCreditedValue: value, usdCents: creditsCents };
        },
      },
    });
    const listed = creatorOrder(demo.session);
    const offer: PurchaseOffer = {
      ...listed,
      quotes: [
        { method: "credits", quoted: usdCents(30) },
        { method: "mana", amount: 91n as ManaWei },
      ],
      splittable: true,
    };
    const mixed = presentPayment(offer, demo.session, { creditsBalance: usdCents(10), report: () => {} }).options.find((o) => o.method === "mana")!.mixed!;
    expect(mixed).toEqual({ priceCents: 30, creditsCents: 10, credits: 1, manaWei: 61n });
    const line = { asset: offer.asset, listing: { tradeId: "trade-creator-1" }, display: { name: "Rainbow Hat" } };
    render(
      <DemoShell demo={demo} path="/shop/item/x/7">
        <Split line={line} offer={offer} mixed={mixed} />
      </DemoShell>,
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    const auth = demo.shop.log.filter((r) => r.name === "authorizeCredit");
    expect(auth.map((r) => r.body)).toEqual([expect.objectContaining({ usdPriceCents: 30, creditsCents: 10, tradeId: "trade-creator-1" })]);
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    expect(relayedApproval(demo.relay.posts[0])).toEqual({ owner: BOOK.buyer.toLowerCase(), spender: manager, amount: 61n });
    expect(relayedUseCredits(demo.relay.posts[1])).toMatchObject({ maxCreditedValue: 30n, maxUncreditedValue: 61n });
  });

  it("through a wallet that signs only what was confirmed: its sale is held to this item and to the MANA shown, and signs", async () => {
    // The split vector again, signed through a bound entry: the check refuses any useCredits but this item's, with no more
    // MANA from the wallet than the 61 wei shown. A sale that completes here was held to the units and the gap this dialog
    // confirmed.
    const demo = createDemo({
      session: "web3",
      resolvers: {
        trade: async () => creatorTrade({ received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: BOOK.mana, amount: "91", extra: "0x", beneficiary: BOOK.creator }] }),
      },
      handlers: {
        authorizeCredit: ({ body }) => {
          const { usdPriceCents, creditsCents } = body as { usdPriceCents: number; creditsCents: number };
          const value = ((91n * BigInt(creditsCents)) / BigInt(usdPriceCents)).toString();
          const one = batchAuthorization([{ usdPriceCents: creditsCents }]);
          return { ...one, credit: { ...one.credit, amount: value, availableAmount: value }, maxCreditedValue: value, usdCents: creditsCents };
        },
      },
    });
    const signBound = vi.fn(async () => `0x${"11".repeat(64)}1b`);
    registerBoundSigner(demo.wallet, signBound);
    const listed = creatorOrder(demo.session);
    const offer: PurchaseOffer = { ...listed, quotes: [{ method: "credits", quoted: usdCents(30) }, { method: "mana", amount: 91n as ManaWei }], splittable: true };
    const mixed = presentPayment(offer, demo.session, { creditsBalance: usdCents(10), report: () => {} }).options.find((o) => o.method === "mana")!.mixed!;
    const line = { asset: offer.asset, listing: { tradeId: "trade-creator-1" }, display: { name: "Rainbow Hat" } };
    render(
      <DemoShell demo={demo} path="/shop/item/x/7">
        <Split line={line} offer={offer} mixed={mixed} />
      </DemoShell>,
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    // The sale went through the bound entry (the approval, which binds nothing, through the wallet itself).
    expect(signBound).toHaveBeenCalledTimes(1);
    expect(relayedUseCredits(demo.relay.posts[1])).toMatchObject({ maxCreditedValue: 30n, maxUncreditedValue: 61n });
  });

  it("a USD-pegged listing is refused before any credit is authorized: its MANA is only fixed at settlement", async () => {
    let resolved = 0;
    const demo = createDemo({
      session: "web3",
      resolvers: {
        trade: async () => {
          resolved++;
          return creatorTrade();
        },
      },
    });
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    const offer = creatorOrder(demo.session);
    // Never offered for such a line (present.ts); the dialog refuses it all the same.
    const mixed: MixedPayment = { priceCents: usdCents(100), creditsCents: usdCents(50), credits: 5, manaWei: (MANA / 2n) as MixedPayment["manaWei"] };
    const line = { asset: offer.asset, listing: { tradeId: "trade-creator-1" }, display: { name: "Rainbow Hat" } };
    render(
      <DemoShell demo={demo} path="/shop/item/x/7">
        <Split line={line} offer={offer} mixed={mixed} />
      </DemoShell>,
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByRole("alert", {}, { timeout: 5000 })).toHaveTextContent("Nothing was charged.");
    expect(resolved).toBeGreaterThan(0);
    expect(demo.shop.log.some((r) => r.name === "authorizeCredit")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("a credit above the node's share (here the whole price, no MANA left) is refused, never paid with the gap shown before, and released", async () => {
    // A 2.3 MANA credit on the 2.3 MANA mint, where the share is 1 MANA: the terms the buyer confirmed no longer hold.
    const { demo } = setup(undefined, undefined, (23n * MANA) / 10n);
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByRole("alert", {}, { timeout: 5000 })).toHaveTextContent("We couldn't complete the purchase. Nothing was charged.");
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
  });

  it("a declined signature releases the credit and says nothing was charged", async () => {
    const { demo } = setup();
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    demo.wallet.next = "reject";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("You cancelled the request in your wallet. Nothing was charged.", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
  });

  it("refuses a credit signed for a manager the Shop does not know, before approving or relaying anything", async () => {
    const stranger = "0x000000000000000000000000000000000000dead";
    const { demo } = setup(stranger);
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    demo.chain.allowances.set(`${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${manager}`, 10n ** 21n);
    const before = new Map(demo.chain.allowances);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByRole("alert", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(0);
    expect(demo.chain.allowances).toEqual(before);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
  });

  it("a split left confirming is recorded for this account and item, so a dialog opened again offers no second one", async () => {
    const { line, unmount, again } = setup(undefined, "none");
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 8000 })).toBeTruthy();
    // With the item's name, so a purchase of another item it holds back can say which item to check.
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))?.itemName).toBe("Rainbow Hat");
    unmount();
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(screen.getByTestId("combined-check-again")).toBeEnabled();
  });
});

describe("a split whose outcome is not known", () => {
  const managerKey = () => `${CHAIN.POLYGON}:${BOOK.buyer.toLowerCase()}:${requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase()}`;
  /** The buyer's meta-transaction nonce on MANA, as the fake chain answers `getNonce`. */
  const manaNonceKey = () => `${requireContracts(CHAIN.POLYGON).mana.address.toLowerCase()}:${BOOK.buyer.toLowerCase()}`;
  const authorizations = (demo: ReturnType<typeof createDemo>) => demo.shop.log.filter((r) => r.name === "authorizeCredit").length;

  it("a sale the relay may have sent (its answer lost) is held confirming, kept on reopen, and nothing is authorized or sent again", async () => {
    const { demo, line, unmount, again } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "fail-after-send";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(authorizations(demo)).toBe(1);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    const held = readSplitHold(BOOK.buyer, splitHoldLine(line.asset));
    expect(held).toMatchObject({ txHash: null, chainId: CHAIN.POLYGON, creditId: expect.any(String), creditExpiresAt: expect.any(Number) });
    unmount();
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(screen.getByTestId("combined-check-again")).toBeDisabled();
    expect(demo.relay.posts).toHaveLength(1);
    expect(authorizations(demo)).toBe(1);
  });

  it("control: a sale the relay marked as not sent is not held; declined in the wallet, its credit is released", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "refuse";
    demo.wallet.next = "reject";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("You cancelled the request in your wallet. Nothing was charged.", {}, { timeout: 5000 })).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    expect(screen.getByTestId("combined-confirm")).toBeEnabled();
  });

  it.each([
    ["refuses", true],
    ["keeps without a word", false],
  ] as const)("a sale that provably sent nothing, whose record the storage %s, says what happened and stays held: Check again shows that once the record can go", async (_, throws) => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "refuse";
    demo.wallet.next = "reject";
    const removeItem = Storage.prototype.removeItem;
    const stuck = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
      if (throws) throw new DOMException("The operation is insecure.", "SecurityError");
    });
    const declined = "You cancelled the request in your wallet. Nothing was charged.";
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      expect(await screen.findByText(declined, {}, { timeout: 5000 })).toBeTruthy();
      expect(screen.getByTestId("combined-check-notice")).toHaveTextContent("This browser couldn't update its record of this purchase. Check again in a moment.");
      // Held, and said for what it is: the outcome this run knows (nothing sent), never "sent".
      expect(screen.getByTestId("combined-sent")).toHaveTextContent(declined);
      // Still held, as it would be on the next open: no Pay beside it.
      expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).not.toBeNull();
      expect(screen.queryByTestId("combined-confirm")).toBeNull();
    } finally {
      stuck.mockRestore();
    }
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    expect(screen.getByText(declined)).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    // Its credit went back once, when the sale failed; nothing more on Check again.
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(1);
  });

  it("after a refusal the relay marked as not sent, a direct sale whose wallet lost its answer (4900) is held: its credit is kept", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "refuse";
    demo.wallet.next = "lost";
    // What the record holds the moment the wallet is handed the sale.
    const seen: { record: SplitHold | null } = { record: null };
    const request = demo.wallet.request.bind(demo.wallet);
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method === "eth_sendTransaction") seen.record = readSplitHoldRecord(BOOK.buyer, splitHoldLine(line.asset));
      return request(args);
    }) as typeof demo.wallet.request;
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.wallet.sent).toHaveLength(1);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: null, creditId: expect.any(String) });
    // The identity of the very call the wallet was handed, kept before it was: not the relay's refused one.
    expect(seen.record?.sale?.envelope).toBe(splitEnvelope(demo.wallet.sent[0]!.data));
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))?.sale?.envelope).toBe(splitEnvelope(demo.wallet.sent[0]!.data));
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
  });

  it("a direct sale the wallet sent and lost the answer to is settled by its credit's record: its own useCredits, read by its sender, completes it", async () => {
    // The credit the node issues (batchAuthorization's salt), listed SETTLED by the wallet's transaction once it says so.
    const credit = `0x${"a1".repeat(32)}`;
    const listed: { txHash: string | null } = { txHash: null };
    const { demo, line, unmount, again } = setup(undefined, undefined, MANA, 60, {
      userPurchases: () => ({
        purchases: listed.txHash ? [{ id: `${credit}:0`, status: "SETTLED", usdCents: 50, createdAt: 1, txHash: listed.txHash }] : [],
        total: listed.txHash ? 1 : 0,
      }),
    });
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "refuse";
    demo.wallet.next = "lost";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: null, sale: expect.objectContaining({ creditId: credit }) });
    // The wallet's own transaction, mined: the node lists the credit SETTLED by it.
    const [sentHash] = [...demo.chain.transactions.entries()].find(([, tx]) => tx.from === BOOK.buyer.toLowerCase())!;
    demo.chain.receipts.set(sentHash, "success");
    listed.txHash = sentHash;
    // Past its hold and its credit's expiry, opened again: Check again has something to do.
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now() + SPLIT_HOLD_MS + 120_000);
    try {
      unmount();
      again();
      await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
      expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    } finally {
      clock.mockRestore();
    }
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
  });

  it("the record written before the sale leaves carries its terms: a tab that dies mid-send leaves them for any surface to settle", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    // The relay is slow to answer: the sale is out of this page's hands, its outcome not yet known.
    let answer!: () => void;
    const slow = new Promise<void>((resolve) => (answer = resolve));
    const relayed = demo.services.fetchImpl!;
    // The signed execution the relay is asked to send, and what the record holds the moment it is asked.
    const seen: { posted: Hex | null; record: SplitHold | null } = { posted: null, record: null };
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      if (!seen.posted) {
        seen.posted = (JSON.parse(String(args[1]?.body)) as { transactionData: { params: [string, Hex] } }).transactionData.params[1];
        seen.record = readSplitHoldRecord(BOOK.buyer, splitHoldLine(line.asset));
      }
      await slow;
      return relayed(...args);
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await waitFor(() => expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).not.toBeNull());
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({
      txHash: null,
      sale: {
        buyer: BOOK.buyer.toLowerCase(),
        manager: requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase(),
        creditWei: MANA.toString(),
        gapWei: ((13n * MANA) / 10n).toString(),
        target: BOOK.store.contract.toLowerCase(),
        hold: { line: splitHoldLine(line.asset) },
      },
    });
    // Its envelope, the identity of those very bytes, was kept before they went to the relay.
    expect(seen.record?.sale?.envelope).toBe(splitEnvelope(seen.posted!));
    // And the item's name, so a purchase of another item it holds back can say which item to check.
    expect(seen.record?.itemName).toBe("Rainbow Hat");
    answer();
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
  });

  const OTHER = `0x${"0e".repeat(32)}`;
  const holdKey = (line: ReturnType<typeof setup>["line"]) => `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${splitHoldLine(line.asset)}`;
  const nowSeconds = () => Math.floor(Date.now() / 1000);
  /** Check again clicked, and done reading (the button back on). */
  async function checkAgain() {
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
  }

  it("a sale sent sixteen minutes ago with a hash, its credit still spendable, is kept on reopen: no Pay, and a missing receipt lets nothing go", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    const sale: SplitSale = {
      buyer: BOOK.buyer.toLowerCase(),
      chainId: CHAIN.POLYGON,
      manager: requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase(),
      creditId: OTHER,
      creditWei: MANA.toString(),
      gapWei: ((13n * MANA) / 10n).toString(),
      target: BOOK.store.contract.toLowerCase(),
      selector: "0x12345678",
      callData: "0xabcdef",
    };
    const record = { at: Date.now() - 16 * 60 * 1000, attempt: "a1", txHash: `0x${"5a".repeat(32)}`, chainId: CHAIN.POLYGON, creditId: OTHER, creditExpiresAt: nowSeconds() + 300, sale };
    localStorage.setItem(holdKey(line), JSON.stringify(record));
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    await checkAgain();
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ attempt: "a1", txHash: record.txHash });
    // Nothing on chain to read: the node is asked, lists nothing for its credit, and that settles nothing.
    expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true);
  });

  it("a dialog left open past the hold keeps a sale with a hash whose receipt is not in, while its credit can still be spent", async () => {
    const { demo, line } = setup(undefined, "none", MANA, 3600);
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 8000 })).toBeTruthy();
    const record = readSplitHold(BOOK.buyer, splitHoldLine(line.asset));
    expect(record?.txHash).toBeTruthy();
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now() + SPLIT_HOLD_MS + 60_000);
    try {
      await checkAgain();
      expect(screen.getByTestId("combined-sent")).toBeTruthy();
      expect(screen.queryByTestId("combined-confirm")).toBeNull();
      expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: record!.txHash, attempt: record!.attempt });
    } finally {
      clock.mockRestore();
    }
  });

  it("two tabs paying at once: one takes the item's lock and sends, the other authorizes and sends nothing", async () => {
    const { demo, again } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    again();
    const [first, second] = screen.getAllByTestId("combined-confirm");
    await act(async () => {
      fireEvent.click(first!);
      fireEvent.click(second!);
    });
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    // The second finds the manager's grant lock taken (a sale takes it before its item's).
    expect(await screen.findByText(/is in progress in another window\. Try again in a moment\. Nothing was charged here\./)).toBeTruthy();
    expect(authorizations(demo)).toBe(1);
    expect(demo.relay.posts).toHaveLength(1);
  });

  it("without Web Locks nothing is authorized or sent: this browser can't make sure the split goes once", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    demo.services.locks = null;
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(/can't make sure a purchase with Credits and MANA is sent only once/)).toBeTruthy();
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  /** What another tab of this browser leaves when its split's answer is lost: held, no hash, its credit still spendable. */
  const holdFromAnotherTab = (line: ReturnType<typeof setup>["line"]) =>
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${splitHoldLine(line.asset)}`,
      JSON.stringify({ at: Date.now(), txHash: null, chainId: CHAIN.POLYGON, creditId: OTHER, creditExpiresAt: Math.floor(Date.now() / 1000) + 300 }),
    );

  it("a hold one tab wrote stops the purchase in another: a fresh dialog, with a session of its own, shows it confirming and sends nothing", async () => {
    const { demo, line, unmount, again } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    demo.relay.state.mode = "fail-after-send";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    unmount();
    // Another tab: its session storage starts empty, this browser's local storage is the same one.
    sessionStorage.clear();
    demo.relay.state.mode = "ok";
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(demo.relay.posts).toHaveLength(1);
    expect(authorizations(demo)).toBe(1);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: null, creditId: expect.any(String) });
  });

  it("a hold on the item through another listing (another surface may sell it through a creator's trade) stops this one too", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    // This dialog buys the store's mint; the hold was written for the same item bought through a trade, under the item's
    // own line (it names no listing).
    expect(line.listing).toEqual({ acquisition: "store" });
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${splitHoldLine(line.asset)}`,
      JSON.stringify({ at: Date.now(), attempt: "elsewhere", txHash: null, chainId: CHAIN.POLYGON, creditId: OTHER, creditExpiresAt: Math.floor(Date.now() / 1000) + 300 }),
    );
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(authorizations(demo)).toBe(0);
  });

  it("a dialog already open when another tab's hold appears reads it again on Pay: shown confirming, nothing authorized or sent", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    expect(screen.getByTestId("combined-confirm")).toBeEnabled();
    holdFromAnotherTab(line);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("a hold of this item another tab wrote while the approval was open stops the approve itself, under its lock: nothing sent, no credit", async () => {
    const { demo, line } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    holdFromAnotherTab(line);
    await act(async () => fireEvent.click(approve));
    expect(await screen.findByText(whole("A purchase of this item with Credits and MANA is still confirming. Nothing was charged here."), {}, { timeout: 5000 })).toBeTruthy();
    // Not even the approve went out (it would have set the allowance from under the other purchase); found under the lock,
    // before the wallet was asked.
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))?.creditId).toBe(OTHER);
  });

  it("a hold of this item whose credit the chain proves expired still stops the approve: only that purchase found out lets the item go", async () => {
    const { demo, line } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    // Its credit expired a minute ago, and the finalized block has reached it; whether that purchase went through is unknown.
    const expiresAt = nowSeconds() - 60;
    demo.chain.chainTime = expiresAt;
    const asked: number[] = [];
    const read = demo.chain.finalizedTime!.bind(demo.chain);
    demo.chain.finalizedTime = (chainId, signal) => {
      asked.push(chainId);
      return read(chainId, signal);
    };
    localStorage.setItem(holdKey(line), JSON.stringify({ at: Date.now() - 20 * 60 * 1000, attempt: "another", txHash: null, chainId: CHAIN.POLYGON, creditId: OTHER, creditExpiresAt: expiresAt }));
    await act(async () => fireEvent.click(approve));
    expect(await screen.findByText(whole("A purchase of this item with Credits and MANA is still confirming. Nothing was charged here."), {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    // Such a proof never lets this item's hold go, so its credit's expiry isn't even asked.
    expect(asked).toEqual([]);
  });

  it("a hold of this item another tab wrote once the approve had gone is read by the item's claim: no credit is authorized, the other shown confirming", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    // The approve is relayed; right after, another tab writes its hold of this item.
    const relayed = demo.services.fetchImpl!;
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      const answer = await relayed(...args);
      if (relayedApproval(JSON.parse(String(args[1]?.body)))) holdFromAnotherTab(line);
      return answer;
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    // The approval alone was relayed; no credit was reserved for a sale that was never going to be sent.
    expect(demo.relay.posts).toHaveLength(1);
    expect(relayedApproval(demo.relay.posts[0])).not.toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))?.creditId).toBe(OTHER);
  });

  /** Another item's line: the same collection's item on another contract. */
  const anotherItem = (line: ReturnType<typeof setup>["line"]) => splitHoldLine({ ...line.asset, contract: evmAddress(`0x${"ab".repeat(20)}`) });
  /** Another item's split, from any tab or surface of this browser: held, no hash, its credit spendable for five more minutes. */
  const anotherItemHeld = (line: ReturnType<typeof setup>["line"], fields: Record<string, unknown> = {}) =>
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${anotherItem(line)}`,
      JSON.stringify({ at: Date.now(), attempt: "another", txHash: null, chainId: CHAIN.POLYGON, creditId: `0x${"0f".repeat(32)}`, creditExpiresAt: nowSeconds() + 300, ...fields }),
    );
  const IN_FLIGHT = "Another purchase with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here.";
  const signatures = (demo: ReturnType<typeof createDemo>) => demo.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4").length;

  it("another item's split that may still spend the allowance stops this one before anything is asked: no approve, no credit, nothing sent", async () => {
    const { demo, line } = setup();
    anotherItemHeld(line);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(IN_FLIGHT)).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    // Its record, from before names were kept, says no item: nothing to link to.
    expect(screen.queryByTestId("combined-held-item")).toBeNull();
    // A run of it still preparing (no credit yet, a fresh hold) holds this one the same.
    anotherItemHeld(line, { creditId: null, creditExpiresAt: null });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await waitFor(() => expect(screen.getByTestId("combined-confirm")).toBeEnabled());
    expect(screen.getByText(IN_FLIGHT)).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(signatures(demo)).toBe(0);
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("another item's split that appears while the wallet signs the approval stops the approve itself, under its lock: nothing sent", async () => {
    const { demo, line } = setup();
    // Another tab or surface writes its hold while this wallet signs.
    const request = demo.wallet.request.bind(demo.wallet);
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      const answer = await request(args);
      if (args.method === "eth_signTypedData_v4") anotherItemHeld(line);
      return answer;
    }) as typeof demo.wallet.request;
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText(whole(IN_FLIGHT), {}, { timeout: 5000 })).toBeTruthy();
    // Signed, but neither recorded nor sent: it would have set the allowance from under the other purchase.
    expect(signatures(demo)).toBe(1);
    expect(demo.relay.posts).toHaveLength(0);
    expect(Object.keys(localStorage).filter((k) => k.startsWith("dcl-shop-exact-grant:"))).toEqual([]);
    expect(authorizations(demo)).toBe(0);
  });

  it("another item's split that appears once the approve has gone stops the sale under the grant's lock: no credit, no sale", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    const relayed = demo.services.fetchImpl!;
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      const answer = await relayed(...args);
      if (relayedApproval(JSON.parse(String(args[1]?.body)))) anotherItemHeld(line);
      return answer;
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText(whole(IN_FLIGHT), {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(relayedApproval(demo.relay.posts[0])).not.toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
  });

  it("another item's credit holds this one until the chain's finalized block reaches its expiry; this browser's clock past it proves nothing", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    // Its credit's expiry is a minute behind this browser's clock, and a second ahead of the finalized block.
    const expiresAt = nowSeconds() - 60;
    anotherItemHeld(line, { creditExpiresAt: expiresAt });
    demo.chain.chainTime = expiresAt - 1;
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(IN_FLIGHT)).toBeTruthy();
    expect(authorizations(demo)).toBe(0);
    // The finalized block reaches it: the manager can't spend that credit any more, and this purchase goes ahead.
    demo.chain.chainTime = expiresAt;
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(authorizations(demo)).toBe(1);
    expect(demo.relay.posts).toHaveLength(1);
  });

  it("a finalized time read that hangs at the approve click gives way before the approval takes its lock: the other split holds, nothing signed or sent", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    demo.services.finalizedTimeMs = 50;
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    let signal: AbortSignal | undefined;
    let heldDuringRead: string[] | null = null;
    demo.chain.finalizedTime = (_chainId, s) => {
      signal = s;
      heldDuringRead = [...locks.held];
      return new Promise<number>(() => {});
    };
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    // While the approval is shown, another item's split shows up, its credit past its expiry on this browser's clock only.
    anotherItemHeld(line, { creditExpiresAt: nowSeconds() - 60 });
    await act(async () => fireEvent.click(approve));
    expect(await screen.findByText(whole(IN_FLIGHT), {}, { timeout: 5000 })).toBeTruthy();
    expect(signal?.aborted).toBe(true);
    // No lock waited on the chain, and none is left held: another window can take the grant's lock and try.
    expect(heldDuringRead).toEqual([]);
    expect([...locks.held]).toEqual([]);
    // Held back under the lock before the wallet was asked.
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
  });

  it("other items' credits are proven all at once: two hanging finalized time reads cost one deadline, not one each", async () => {
    const { demo, line, unmount, again } = setup();
    unmount();
    demo.services.finalizedTimeMs = 50;
    // Two other items' splits, their credits past expiry on this browser's clock only.
    anotherItemHeld(line, { creditExpiresAt: nowSeconds() - 60 });
    const third = splitHoldLine({ ...line.asset, contract: evmAddress(`0x${"cd".repeat(20)}`) });
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${third}`,
      JSON.stringify({ at: Date.now(), attempt: "third", txHash: null, chainId: CHAIN.POLYGON, creditId: `0x${"1f".repeat(32)}`, creditExpiresAt: nowSeconds() - 60 }),
    );
    // Each read hangs until its deadline aborts it; how many are open at once is counted.
    let open = 0;
    let most = 0;
    demo.chain.finalizedTime = (_chainId, signal) => {
      open++;
      most = Math.max(most, open);
      signal?.addEventListener("abort", () => open--);
      return new Promise<number>(() => {});
    };
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(IN_FLIGHT)).toBeTruthy();
    expect(most).toBe(2);
    expect(authorizations(demo)).toBe(0);
  });

  it("another item's split whose record names it is named, with a link to that item's page, where it can be checked again", async () => {
    const { demo, line } = setup(undefined, undefined, MANA, undefined, {}, { "/shop/item/:contract/:itemId": <p>THE OTHER ITEM'S PAGE</p> });
    anotherItemHeld(line, { itemName: "Neon Visor" });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("Your purchase of Neon Visor with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here.")).toBeTruthy();
    const itemId = line.asset.token.kind === "item" ? line.asset.token.itemId : "";
    expect(screen.getByTestId("combined-held-item")).toHaveTextContent("Open Neon Visor");
    expect(screen.getByTestId("combined-held-item")).toHaveAttribute("href", `/shop/item/0x${"ab".repeat(20)}/${itemId}`);
    // A resale's hold links to the token's page.
    expect(screen.queryByText("THE OTHER ITEM'S PAGE")).toBeNull();
    localStorage.removeItem(`dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${anotherItem(line)}`);
    const token = splitHoldLine(tokenAsset(CHAIN.POLYGON, evmAddress(`0x${"cd".repeat(20)}`), "42"));
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${token}`,
      JSON.stringify({ at: Date.now(), attempt: "resale", txHash: null, chainId: CHAIN.POLYGON, creditId: `0x${"2f".repeat(32)}`, creditExpiresAt: nowSeconds() + 300, itemName: "Rare Cape" }),
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("Your purchase of Rare Cape with Credits and MANA is still confirming. Try again once it's done. Nothing was charged here.")).toBeTruthy();
    expect(screen.getByTestId("combined-held-item")).toHaveAttribute("href", `/shop/token/0x${"cd".repeat(20)}/42`);
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("the link to the item holding this one back opens its page within the Shop, without reloading it", async () => {
    const { line } = setup(undefined, undefined, MANA, undefined, {}, { "/shop/item/:contract/:itemId": <p>THE OTHER ITEM'S PAGE</p> });
    anotherItemHeld(line, { itemName: "Neon Visor" });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("combined-held-item")));
    expect(await screen.findByText("THE OTHER ITEM'S PAGE")).toBeTruthy();
  });

  it("of two other items holding this one back, the one whose record names its item is named, whichever comes first", async () => {
    const { line } = setup();
    // An older record with no name first, then one that names its item.
    anotherItemHeld(line);
    const named = splitHoldLine({ ...line.asset, contract: evmAddress(`0x${"ef".repeat(20)}`) });
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${named}`,
      JSON.stringify({ at: Date.now(), attempt: "named", txHash: null, chainId: CHAIN.POLYGON, creditId: `0x${"3f".repeat(32)}`, creditExpiresAt: nowSeconds() + 300, itemName: "Neon Visor" }),
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(/Your purchase of Neon Visor with Credits and MANA is still confirming/)).toBeTruthy();
    expect(screen.getByTestId("combined-held-item").getAttribute("href")).toContain(`0x${"ef".repeat(20)}`);
  });

  it("a record of another purchase whose item name isn't text is one this browser can't read: nothing asked", async () => {
    const { demo, line } = setup();
    anotherItemHeld(line, { itemName: 42 });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("This browser can't read your other purchases with Credits and MANA right now, so nothing was charged here.")).toBeTruthy();
    expect(screen.queryByTestId("combined-held-item")).toBeNull();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(authorizations(demo)).toBe(0);
  });

  it("a record of another purchase this browser can't read stops this one before anything is asked, and says so", async () => {
    const { demo, line } = setup();
    // A credit id that isn't a string: not a hold this browser can tell anything from.
    anotherItemHeld(line, { creditId: 42 });
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("This browser can't read your other purchases with Credits and MANA right now, so nothing was charged here.")).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(signatures(demo)).toBe(0);
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("a browser that cannot keep the record sends nothing: the credit is released and the buyer told why", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const setItem = Storage.prototype.setItem;
    const full = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.startsWith("dcl-shop-buynow-split:")) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      const told = "Your browser couldn't keep a record of this purchase, so it wasn't sent. Nothing was charged.";
      expect(await screen.findByText(told, {}, { timeout: 5000 })).toBeTruthy();
    } finally {
      full.mockRestore();
    }
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(1);
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    expect(screen.getByTestId("combined-confirm")).toBeEnabled();
  });

  it("a receipt read aborted after the relay answered the sale's hash keeps the sale pending: its credit kept, held on reopen, completed by its receipt", async () => {
    const { demo, line, unmount, again } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const read = demo.chain.receipt;
    demo.chain.receipt = async () => {
      throw new DOMException("Aborted", "AbortError");
    };
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
    const held = readSplitHold(BOOK.buyer, splitHoldLine(line.asset));
    expect(held).toMatchObject({ txHash: expect.any(String), creditId: expect.any(String) });
    unmount();
    again();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    // Its receipt can be read again, and it mined: Check again completes it, nothing sent twice.
    demo.chain.receipt = read;
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success")).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
  });

  it.each([
    ["still reserved (PENDING)", "PENDING"],
    ["not listed yet", null],
  ] as const)("its own bytes mined and reverted, its credit %s: held with no credit retired until the node settles it, and bought once", async (_, first) => {
    const credit = `0x${"a1".repeat(32)}`;
    const sibling = `0x${"ab".repeat(32)}`;
    const listed: { status: "PENDING" | "SETTLED" | null; txHash: string | null } = { status: first, txHash: null };
    const { demo, line } = setup(undefined, "reverted", MANA, undefined, {
      userPurchases: () => ({
        purchases: listed.status ? [{ id: `${credit}:0`, status: listed.status, usdCents: 50, createdAt: 1, txHash: listed.txHash }] : [],
        total: listed.status ? 1 : 0,
      }),
    });
    const cancels = () => demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations").length;
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(cancels()).toBe(0);
    const held = readSplitHold(BOOK.buyer, splitHoldLine(line.asset));
    expect(held).toMatchObject({ txHash: expect.any(String), creditId: credit });
    // Checked again while the node still says so: nothing changes.
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toEqual(held);
    expect(cancels()).toBe(0);
    // A sibling invocation of the same terms had run: the node settles the credit by it.
    const [to, input] = (demo.relay.posts.at(-1) as { transactionData: { params: [string, Hex] } }).transactionData.params;
    demo.chain.transactions.set(sibling, { from: null, to, input });
    demo.chain.receipts.set(sibling, "success");
    Object.assign(listed, { status: "SETTLED", txHash: sibling });
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(cancels()).toBe(0);
    expect(demo.relay.posts).toHaveLength(1);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
  });

  it.each([
    ["refuses", true],
    ["keeps without a word", false],
  ] as const)("a live purchase whose record the storage %s is not shown complete: held with its hash, and Check again finishes it once the record can go", async (_, throws) => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const removeItem = Storage.prototype.removeItem;
    const stuck = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
      if (throws) throw new DOMException("The operation is insecure.", "SecurityError");
    });
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      expect(await screen.findByTestId("combined-check-notice", {}, { timeout: 5000 })).toHaveTextContent("This browser couldn't update its record of this purchase. Check again in a moment.");
      expect(screen.queryByTestId("combined-success")).toBeNull();
      expect(screen.getByTestId("combined-sent")).toBeTruthy();
      expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: expect.any(String), creditId: expect.any(String) });
      expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
    } finally {
      stuck.mockRestore();
    }
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    expect(demo.relay.posts).toHaveLength(1);
  });

  it("a sibling the node settled, whose record the storage keeps, is held with the sibling's hash: Check again reads it at once, not the history", async () => {
    const credit = `0x${"a1".repeat(32)}`;
    const replayed = `0x${"ab".repeat(32)}`;
    const box: { demo: ReturnType<typeof setup>["demo"] | null } = { demo: null };
    const { demo, line } = setup(undefined, "reverted", MANA, undefined, {
      userPurchases: () => {
        // The very execution the relay was given, run again in another transaction, which mined: the node settled it.
        const [to, input] = (box.demo!.relay.posts.at(-1) as { transactionData: { params: [string, Hex] } }).transactionData.params;
        box.demo!.chain.transactions.set(replayed, { from: null, to, input });
        box.demo!.chain.receipts.set(replayed, "success");
        return { purchases: [{ id: `${credit}:0`, status: "SETTLED", usdCents: 50, createdAt: 1, txHash: replayed }], total: 1 };
      },
    });
    box.demo = demo;
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const removeItem = Storage.prototype.removeItem;
    const stuck = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
    });
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      expect(await screen.findByTestId("combined-check-notice", {}, { timeout: 5000 })).toHaveTextContent("couldn't update its record");
      expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))?.txHash).toBe(replayed);
    } finally {
      stuck.mockRestore();
    }
    const reads = demo.shop.log.filter((r) => r.name === "userPurchases").length;
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.shop.log.filter((r) => r.name === "userPurchases")).toHaveLength(reads);
  });

  it("a node that serves the receipt a moment before the transaction gets one more look: the purchase completes, not left confirming", async () => {
    const { demo } = setup(undefined, undefined, MANA, undefined, { userPurchases: () => ({ purchases: [], total: 0 }) });
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const read = demo.chain.transaction!;
    let first = true;
    demo.chain.transaction = async (chainId, hash) => {
      if (first) {
        first = false;
        return null;
      }
      return read(chainId, hash);
    };
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(first).toBe(false);
  });

  it("a live outcome whose record the storage will neither clear nor rewrite says so: once closed, checking it can take until its Credits expire", async () => {
    const { demo, line } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const removeItem = Storage.prototype.removeItem;
    const setItem = Storage.prototype.setItem;
    let writes = 0;
    const stuckRemove = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
    });
    // Written before the sale leaves (its terms, then its envelope); every write after that fails.
    const stuckWrite = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.startsWith("dcl-shop-buynow-split:") && ++writes > 2) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      expect(await screen.findByTestId("combined-check-notice", {}, { timeout: 5000 })).toHaveTextContent(
        "This browser couldn't save this purchase's transaction. Once you close this, checking it can take until its Credits expire.",
      );
      expect(screen.queryByTestId("combined-success")).toBeNull();
      // What is stored is the record made before it left: no hash.
      expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: null });
    } finally {
      stuckRemove.mockRestore();
      stuckWrite.mockRestore();
    }
    // The storage recovers with the dialog still open: Check again reads the hash it kept, and completes the purchase.
    const reads: string[] = [];
    const receipt = demo.chain.receipt.bind(demo.chain);
    demo.chain.receipt = async (chainId, hash, ...rest) => {
      reads.push(hash.toLowerCase());
      return receipt(chainId, hash, ...rest);
    };
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(reads.length).toBeGreaterThan(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
  });

  it("a hash it couldn't save survives its credit's expiry being noted: the next Check again reads its receipt and completes the purchase, sent once", async () => {
    const credit = `0x${"a1".repeat(32)}`;
    const { demo } = setup(undefined, undefined, MANA, undefined, {
      userPurchases: () => ({ purchases: [{ id: `${credit}:0`, status: "EXPIRED", usdCents: 50, createdAt: 1, txHash: null }], total: 1 }),
    });
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const removeItem = Storage.prototype.removeItem;
    const setItem = Storage.prototype.setItem;
    let writes = 0;
    const stuckRemove = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
    });
    // Written before the sale leaves (its terms, then its envelope); every write after that fails: its hash isn't saved.
    const stuckWrite = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key.startsWith("dcl-shop-buynow-split:") && ++writes > 2) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
      expect(await screen.findByTestId("combined-check-notice", {}, { timeout: 5000 })).toHaveTextContent("couldn't save this purchase's transaction");
    } finally {
      stuckRemove.mockRestore();
      stuckWrite.mockRestore();
    }
    // The storage is back and the credit's expiry has passed; its receipt is missing on the first look only.
    const start = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(start + 20 * 60_000);
    const reads: string[] = [];
    const receipt = demo.chain.receipt.bind(demo.chain);
    let missing = true;
    demo.chain.receipt = async (chainId, hash, ...rest) => {
      reads.push(hash.toLowerCase());
      if (missing) {
        missing = false;
        return null;
      }
      return receipt(chainId, hash, ...rest);
    };
    try {
      // First check: no receipt yet, and the node lists its credit EXPIRED: expiring, noted, still held.
      await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
      await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
      expect(await screen.findByText(/Credits expired unspent/, {}, { timeout: 5000 })).toBeTruthy();
      expect(screen.queryByTestId("combined-success")).toBeNull();
      // Past the grace: the second check reads the receipt again, with the hash it kept, and completes it.
      clock.mockReturnValue(start + 20 * 60_000 + SPLIT_EXPIRY_CONFIRM_MS + 1_000);
      await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
      await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
      expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    } finally {
      clock.mockRestore();
    }
    expect(reads).toHaveLength(2);
    expect(new Set(reads).size).toBe(1);
    expect(demo.relay.posts).toHaveLength(1);
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
  });

  it("a successful receipt for a transaction that is not this sale's, with nothing in the history, is held confirming with that hash, never complete", async () => {
    const { demo, line } = setup(undefined, undefined, MANA, undefined, { userPurchases: () => ({ purchases: [], total: 0 }) });
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    // What the chain shows at the relay's hash: another buyer's useCredits, mined.
    const read = demo.chain.transaction!;
    demo.chain.transaction = async (chainId, hash) => {
      const tx = await read(chainId, hash);
      if (!tx) return tx;
      const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: tx.input });
      return { ...tx, input: encodeExecuteMetaTransaction("functionData", `0x${"cc".repeat(20)}`, meta.args[1] as Hex, `0x${"11".repeat(65)}`) };
    };
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(screen.queryByTestId("combined-success")).toBeNull();
    const held = readSplitHold(BOOK.buyer, splitHoldLine(line.asset));
    expect(held).toMatchObject({ txHash: expect.any(String), creditId: expect.any(String) });
    expect(demo.chain.receipts.get(held!.txHash!.toLowerCase())).toBe("success");
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
  });

  it("a revert of its terms in bytes it did not dispatch (the relay's hash is the same call signed again) is not its own: held, its credit kept", async () => {
    const { demo, line } = setup(undefined, "reverted");
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    // What the chain shows at the relay's hash: the same useCredits, from the same buyer, under another signature.
    const read = demo.chain.transaction!;
    demo.chain.transaction = async (chainId, hash) => {
      const tx = await read(chainId, hash);
      if (!tx) return tx;
      const meta = decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data: tx.input });
      return { ...tx, input: encodeExecuteMetaTransaction("functionData", meta.args[0] as string, meta.args[1] as Hex, `0x${"22".repeat(65)}`) };
    };
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-sent", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toMatchObject({ txHash: expect.any(String), creditId: expect.any(String) });
  });

  it("its own bytes reverted, then the same execution ran in another transaction the node settled: the purchase completes, its credit kept", async () => {
    const credit = `0x${"a1".repeat(32)}`;
    const replayed = `0x${"ab".repeat(32)}`;
    const box: { demo: ReturnType<typeof setup>["demo"] | null } = { demo: null };
    const { demo, line } = setup(undefined, "reverted", MANA, undefined, {
      userPurchases: () => {
        // The very execution the relay was given, run again in another transaction, which mined: the node settled it.
        const [to, input] = (box.demo!.relay.posts.at(-1) as { transactionData: { params: [string, Hex] } }).transactionData.params;
        box.demo!.chain.transactions.set(replayed, { from: null, to, input });
        box.demo!.chain.receipts.set(replayed, "success");
        return { purchases: [{ id: `${credit}:0`, status: "SETTLED", usdCents: 50, createdAt: 1, txHash: replayed }], total: 1 };
      },
    });
    box.demo = demo;
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
  });

  it("a dialog closed while the sale's own wallet prompt is open sends no sale, though the buyer signs it: no POST, its credit let go", async () => {
    const { demo, line, unmount } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    // The wallet holds the sale's signature until the dialog is gone.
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
    act(() => {
      fireEvent.click(screen.getByTestId("combined-confirm"));
    });
    await waitFor(() => expect(asked).toBe(1), { timeout: 5000 });
    unmount();
    await act(async () => {
      sign();
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    expect(demo.relay.posts).toHaveLength(0);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(1);
  });

  it("an approval the sale itself made that didn't take effect says so, nothing bought, with try again last", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    // Enough allowance when the purchase starts, none once its credit is issued: the sale approves first.
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const call = demo.chain.call.bind(demo.chain);
    let short = false;
    demo.chain.call = async (chainId, to, data) => {
      if (!short && data.startsWith("0xdd62ed3e") && demo.shop.log.some((r) => r.name === "authorizeCredit")) {
        short = true;
        demo.chain.allowances.delete(managerKey());
      }
      return call(chainId, to, data);
    };
    // Its approve runs, but another call takes its nonce: the allowance is left short.
    const relayed = demo.services.fetchImpl!;
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      const answer = await relayed(...args);
      demo.chain.allowances.delete(managerKey());
      return answer;
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("The approval didn't take effect. Nothing was bought. Try again.", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
  });

  it("a dialog closed while its sale's own approval confirms sends no sale: only the approve went out, its credit is let go", async () => {
    const { demo, line, unmount } = setup();
    // The allowance reads enough when the purchase starts, then nothing once its credit is issued: the sale approves first.
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const call = demo.chain.call.bind(demo.chain);
    let short = false;
    demo.chain.call = async (chainId, to, data) => {
      if (!short && data.startsWith("0xdd62ed3e") && demo.shop.log.some((r) => r.name === "authorizeCredit")) {
        short = true;
        demo.chain.allowances.delete(managerKey());
      }
      return call(chainId, to, data);
    };
    // The approve's receipt is held back until the dialog is gone.
    let land!: () => void;
    const landing = new Promise<void>((resolve) => (land = resolve));
    let waiting = false;
    const receipt = demo.chain.receipt.bind(demo.chain);
    demo.chain.receipt = async (...args: Parameters<typeof receipt>) => {
      if (!waiting && demo.relay.posts.length === 1) {
        waiting = true;
        await landing;
      }
      return receipt(...args);
    };
    act(() => {
      fireEvent.click(screen.getByTestId("combined-confirm"));
    });
    await waitFor(() => expect(waiting).toBe(true), { timeout: 5000 });
    unmount();
    await act(async () => {
      land();
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    // One POST, the approve's; one signature, the approve's; no sale kept, signed or sent; its credit given back.
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toHaveLength(1);
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4")).toHaveLength(1);
    expect(readSplitHold(BOOK.buyer, splitHoldLine(line.asset))).toBeNull();
    expect(demo.shop.log.filter((r) => r.name === "cancelCreditAuthorizations")).toHaveLength(1);
  });

  it("a dialog closed while the wallet signs its approval records and sends nothing: no grant left to reconcile, no POST", async () => {
    const { demo, unmount } = setup();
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
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    act(() => {
      fireEvent.click(approve);
    });
    await waitFor(() => expect(asked).toBe(1));
    unmount();
    await act(async () => {
      sign();
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    expect(demo.relay.posts).toHaveLength(0);
    expect(Object.keys(localStorage).filter((k) => k.startsWith("dcl-shop-exact-grant:"))).toEqual([]);
    expect(authorizations(demo)).toBe(0);
  });

  it("an approval whose effect can't then be checked (its nonce passed, the allowance unread) says so, and a retry buys", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    // The approve runs; the allowance read right after it fails.
    const down = { on: false };
    const call = demo.chain.call.bind(demo.chain);
    demo.chain.call = async (chainId, to, data) => {
      if (down.on && data.startsWith("0xdd62ed3e")) throw new Error("upstream unavailable");
      return call(chainId, to, data);
    };
    const relayed = demo.services.fetchImpl!;
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      const answer = await relayed(...args);
      if (relayedApproval(JSON.parse(String(args[1]?.body)))) down.on = true;
      return answer;
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText("We couldn't check whether the approval took effect. Try again in a moment.", {}, { timeout: 5000 })).toBeTruthy();
    expect(screen.queryByTestId("combined-sent")).toBeNull();
    // Read again, the approve is in place: nothing more is signed, and the purchase goes through.
    down.on = false;
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toHaveLength(1);
  });

  it("an approval that went through but didn't take effect (its nonce passed, the allowance short) says to try again, and a retry buys", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    // The approve runs, but another call takes its nonce and the allowance is left short.
    const short = { on: true };
    const relayed = demo.services.fetchImpl!;
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      const answer = await relayed(...args);
      if (short.on) demo.chain.allowances.delete(managerKey());
      return answer;
    }) as typeof fetch;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText("The approval didn't take effect. Try again.", {}, { timeout: 5000 })).toBeTruthy();
    expect(screen.queryByTestId("combined-sent")).toBeNull();
    expect(authorizations(demo)).toBe(0);
    // Trying again signs anew, at the next nonce, and the purchase goes through.
    short.on = false;
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toHaveLength(2);
  });

  it("an approval another window is running says so: this one asked the wallet nothing, so it was not sent", async () => {
    const { demo } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    const auth = getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address);
    (demo.services.locks as ReturnType<typeof createFakeLocks>).held.add(exactGrantLock(auth, BOOK.buyer));
    await act(async () => fireEvent.click(approve));
    expect(await screen.findByText(whole("A MANA approval is already in progress in another window. Try again in a moment."))).toBeTruthy();
    expect(screen.queryByText(/Your approval was sent/)).toBeNull();
    expect(demo.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toEqual([]);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("with the relay off, the approval says it can't be sent from here: nothing is signed or sent", async () => {
    const { demo } = setup();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    const approve = await screen.findByTestId("authorize-step-action");
    (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { gasless: false };
    try {
      await act(async () => fireEvent.click(approve));
      expect(await screen.findByText(whole(/^The MANA approval can't be sent from here right now, so nothing was sent\. Try again later\.$/))).toBeTruthy();
    } finally {
      delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__;
    }
    expect(demo.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toEqual([]);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("the approval takes the grant's lock once, at the click, and lets it go only once its sale is sent: no other window's purchase starts between them", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const base = demo.services.locks as LockManager;
    const name = exactGrantLock(getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address), BOOK.buyer);
    // Each time the grant's lock is taken and let go, with how many requests the relay had been sent by then.
    const held: string[] = [];
    demo.services.locks = {
      query: base.query.bind(base),
      request: ((n: string, options: LockOptions, callback: LockGrantedCallback<unknown>) =>
        base.request(n, options, async (lock) => {
          if (n !== name || !lock) return callback(lock);
          held.push(`taken after ${demo.relay.posts.length}`);
          try {
            return await callback(lock);
          } finally {
            held.push(`let go after ${demo.relay.posts.length}`);
          }
        })) as LockManager["request"],
    } as LockManager;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    // Taken before the approve went out, kept while it confirmed and through the sale, let go once both were sent.
    expect(held).toEqual(["taken after 0", "let go after 2"]);
    expect(demo.relay.posts).toHaveLength(2);
  });

  it.each([
    ["sold out", { priceWei: (2_300n * 10n ** 15n).toString(), available: 0 }],
    ["repriced", { priceWei: (2_500n * 10n ** 15n).toString(), available: 10 }],
  ])("a listing %s while the wallet signs the approval is read again after it, under its lock: no credit, no sale, the lock let go", async (_, after) => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // The approval is signed; meanwhile the store's listing changes.
    const request = demo.wallet.request.bind(demo.wallet);
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      const answer = await request(args);
      if (args.method === "eth_signTypedData_v4") demo.services.resolvers!.store = async () => after;
      return answer;
    }) as typeof demo.wallet.request;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText("We couldn't complete the purchase. Nothing was charged.", {}, { timeout: 5000 })).toBeTruthy();
    // The approval alone went out; nothing was reserved or sent for a sale the listing no longer allows.
    expect(demo.relay.posts).toHaveLength(1);
    expect(relayedApproval(demo.relay.posts[0])).not.toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("a dialog closed while the approval reads the listing asks nothing of the wallet: no prompt, no POST, no credit, the lock let go", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // The store's listing is read when the purchase starts, then again at the approve click: that second read waits.
    const store = demo.services.resolvers!.store;
    let reads = 0;
    let answer!: () => void;
    const waiting = new Promise<void>((resolve) => (answer = resolve));
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => {
      if (++reads === 2) await waiting;
      return store(...args);
    };
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    act(() => {
      fireEvent.click(screen.getByTestId("authorize-step-action"));
    });
    await waitFor(() => expect(reads).toBe(2));
    shown.unmount();
    await act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("a dialog closed while its listing is read again after the approval lets the lock go at once: another window takes it, and the late answer sends nothing", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    const name = exactGrantLock(getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address), BOOK.buyer);
    // The store's listing: read when the purchase starts, at the approve click, and once the approval is in; that one waits.
    const store = demo.services.resolvers!.store;
    let reads = 0;
    let answer!: () => void;
    const waiting = new Promise<void>((resolve) => (answer = resolve));
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => {
      if (++reads === 3) await waiting;
      return store(...args);
    };
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    await waitFor(() => expect(reads).toBe(3), { timeout: 5000 });
    expect(locks.held.has(name)).toBe(true);
    shown.unmount();
    // Another window asks for the same lock before that read answers (once the browser has let it go), and gets it.
    await act(async () => {});
    const other = await webLock(locks, name);
    expect(other).not.toBeNull();
    await act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    // Only the approval went out, nothing was reserved, and the other window still holds its lock.
    expect(demo.relay.posts).toHaveLength(1);
    expect(relayedApproval(demo.relay.posts[0])).not.toBeNull();
    expect(authorizations(demo)).toBe(0);
    expect(locks.held.has(name)).toBe(true);
    other!();
    await act(async () => {});
    expect(locks.held.has(name)).toBe(false);
  });

  it("a dialog closed once its sale is under way keeps the lock until that sale is done: no other window takes it meanwhile", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    const name = exactGrantLock(getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address), BOOK.buyer);
    // The sale's own POST to the relay waits.
    const relayed = demo.services.fetchImpl!;
    let saleSent = false;
    let answer!: () => void;
    const waiting = new Promise<void>((resolve) => (answer = resolve));
    demo.services.fetchImpl = (async (...args: Parameters<typeof fetch>) => {
      if (!relayedApproval(JSON.parse(String(args[1]?.body)))) {
        saleSent = true;
        await waiting;
      }
      return relayed(...args);
    }) as typeof fetch;
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    await waitFor(() => expect(saleSent).toBe(true), { timeout: 5000 });
    shown.unmount();
    await act(async () => {});
    // The sale is out: its lock stays with it, so no other window can start beside it.
    expect(await webLock(locks, name)).toBeNull();
    await act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 50));
    });
    await waitFor(() => expect(locks.held.has(name)).toBe(false), { timeout: 5000 });
  });

  it.each([
    ["the wallet moves to another account", "wallet"],
    ["the session and its wallet both move to another account", "session"],
  ] as const)("when %s while the listing is read again after the approval, the dialog ends the attempt where it can be closed: no credit, no sale, the lock let go", async (_, what) => {
    const { demo, shell, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    const store = demo.services.resolvers!.store;
    let reads = 0;
    let answer!: () => void;
    const waiting = new Promise<void>((resolve) => (answer = resolve));
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => {
      if (++reads === 3) await waiting;
      return store(...args);
    };
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    await waitFor(() => expect(reads).toBe(3), { timeout: 5000 });
    const other = BOOK.reseller.toLowerCase();
    act(() => {
      demo.wallet.emit("accountsChanged", [other]);
      if (what === "session") {
        demo.host = { ...demo.host, identity: demoIdentity(other) };
        shown.rerender(shell());
      }
    });
    await act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(await screen.findByText("We couldn't complete the purchase. Nothing was charged.")).toBeTruthy();
    // Nothing under way: the screen drawing it can be closed.
    expect(screen.getByTestId("combined-buy")).toHaveAttribute("data-busy", "false");
    expect(demo.relay.posts).toHaveLength(1);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("a listing read again after the approval that never answers gives way, the dialog still open: no credit, no sale, the lock let go", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    demo.services.listingReadMs = 50;
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    const store = demo.services.resolvers!.store;
    let reads = 0;
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => (++reads === 3 ? new Promise<never>(() => {}) : store(...args));
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText("We couldn't complete the purchase. Nothing was charged.", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("a wallet with no active account when the purchase starts is told to connect: nothing is asked, signed or sent", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    // The wallet answers no account (disconnected), while the session is still signed in.
    demo.wallet.account = "";
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("Connect your wallet to pay with Credits and MANA.")).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
  });

  it.each([
    ["disconnects while both are out, the session staying", true],
    ["says nothing while both are out", false],
  ] as const)("when the wallet %s, its account read on opening and at the click (both seeing the buyer, answered late) decide accordingly", async (_, disconnects) => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // Each account read is answered as the wallet stood when it was asked, and only once the test lets it through.
    const request = demo.wallet.request;
    const late: (() => void)[] = [];
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method !== "eth_accounts") return request(args);
      const answer = await request(args);
      await new Promise<void>((resolve) => late.push(resolve));
      return answer;
    }) as typeof request;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    // The page's own read on opening, and the purchase's at the click: both asked while the wallet was on the buyer.
    await waitFor(() => expect(late).toHaveLength(2));
    if (disconnects) act(() => demo.wallet.emit("accountsChanged", []));
    await act(async () => {
      for (const answer of late) answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    if (disconnects) {
      // The disconnect wins over both answers, asked before it: no Approve, nothing signed, sent or authorized.
      expect(await screen.findByText("Connect your wallet to pay with Credits and MANA.")).toBeTruthy();
      expect(screen.queryByTestId("authorize-step-action")).toBeNull();
      expect(signatures(demo)).toBe(0);
      expect(demo.relay.posts).toHaveLength(0);
      expect(authorizations(demo)).toBe(0);
      expect([...locks.held]).toEqual([]);
      return;
    }
    // Nothing said in between: the late answer is the buyer's, and the purchase goes on as a click at once does.
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    await waitFor(() => expect(demo.relay.posts).toHaveLength(2), { timeout: 5000 });
    expect(authorizations(demo)).toBe(1);
  });

  it("a wallet that doesn't say its account when the purchase starts gives way: told to connect, where the dialog can be closed; its late answer counts for nothing, and trying again asks it again", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    demo.services.accountReadMs = 50;
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // Each account read is answered as the wallet stood when it was asked (the buyer), and only once the test lets it through.
    const request = demo.wallet.request;
    const late: (() => void)[] = [];
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method !== "eth_accounts") return request(args);
      const answer = await request(args);
      await new Promise<void>((resolve) => late.push(resolve));
      return answer;
    }) as typeof request;
    const accountReads = () => demo.wallet.requests.filter((r) => r.method === "eth_accounts").length;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText("Connect your wallet to pay with Credits and MANA.")).toBeTruthy();
    // Nothing under way: the screen drawing it can be closed.
    expect(screen.getByTestId("combined-buy")).toHaveAttribute("data-busy", "false");
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    // The click's read answers at last (the buyer), past its time; the page's own never does.
    await waitFor(() => expect(late).toHaveLength(2));
    const [, atClick] = late as [() => void, () => void];
    await act(async () => {
      atClick();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(screen.getByText("Connect your wallet to pay with Credits and MANA.")).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    // Trying again asks the wallet again, the late answer no one's; it still doesn't answer, and says so again.
    const asked = accountReads();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(accountReads()).toBe(asked + 1);
    expect(await screen.findByText("Connect your wallet to pay with Credits and MANA.")).toBeTruthy();
    // Nothing under way: the screen drawing it can be closed.
    expect(screen.getByTestId("combined-buy")).toHaveAttribute("data-busy", "false");
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("a dialog closed while the wallet says its account goes no further once it answers: no listing read, nothing asked, signed or sent", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    const store = demo.services.resolvers!.store;
    let reads = 0;
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => {
      reads += 1;
      return store(...args);
    };
    const request = demo.wallet.request;
    const late: (() => void)[] = [];
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method !== "eth_accounts") return request(args);
      const answer = await request(args);
      await new Promise<void>((resolve) => late.push(resolve));
      return answer;
    }) as typeof request;
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await waitFor(() => expect(late).toHaveLength(2));
    const before = reads;
    shown.unmount();
    // The wallet answers the buyer, the dialog gone.
    await act(async () => {
      for (const answer of late) answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(reads).toBe(before);
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("when the wallet disconnects once the click's account read (the buyer) has brought up Approve, before the page's own read answers, nothing is asked of the wallet: no prompt, no POST, no credit, the lock let go", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // Each account read is answered as the wallet stood when it was asked, and only once the test lets it through.
    const request = demo.wallet.request;
    const late: (() => void)[] = [];
    demo.wallet.request = (async (args: Parameters<typeof request>[0]) => {
      if (args.method !== "eth_accounts") return request(args);
      const answer = await request(args);
      await new Promise<void>((resolve) => late.push(resolve));
      return answer;
    }) as typeof request;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await waitFor(() => expect(late).toHaveLength(2));
    const [onOpening, atClick] = late as [() => void, () => void];
    // Only the click's read answers (the buyer): Approve comes up, the page's own copy of the account still unheard.
    await act(async () => atClick());
    const approve = await screen.findByTestId("authorize-step-action");
    // Then the wallet disconnects, the session staying: an event that leaves the page's copy where it was (none).
    act(() => demo.wallet.emit("accountsChanged", []));
    await act(async () => {
      onOpening();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    await act(async () => {
      fireEvent.click(approve);
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it.each([
    ["the wallet moves to another account", "wallet"],
    ["the session and its wallet both move to another account", "session"],
    ["the wallet disconnects, the session staying", "disconnect"],
  ] as const)("when %s while the approval reads the listing, nothing is asked of the wallet: no prompt, no POST, no credit, the lock let go", async (_, what) => {
    const { demo, shell, unmount, again } = setup();
    unmount();
    const locks = demo.services.locks as ReturnType<typeof createFakeLocks>;
    // The store's listing is read when the purchase starts, then again at the approve click: that second read waits.
    const store = demo.services.resolvers!.store;
    let reads = 0;
    let answer!: () => void;
    const waiting = new Promise<void>((resolve) => (answer = resolve));
    demo.services.resolvers!.store = async (...args: Parameters<typeof store>) => {
      if (++reads === 2) await waiting;
      return store(...args);
    };
    const shown = again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    act(() => {
      fireEvent.click(screen.getByTestId("authorize-step-action"));
    });
    await waitFor(() => expect(reads).toBe(2));
    const other = BOOK.reseller.toLowerCase();
    act(() => {
      // The wallet moves (or, with "disconnect", has no account any more); with "session", the signed-in account follows it,
      // so the two agree again, on another buyer.
      demo.wallet.emit("accountsChanged", what === "disconnect" ? [] : [other]);
      if (what === "session") {
        demo.host = { ...demo.host, identity: demoIdentity(other) };
        shown.rerender(shell());
      }
    });
    await act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(signatures(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
    expect(authorizations(demo)).toBe(0);
    expect([...locks.held]).toEqual([]);
  });

  it("without Web Locks no approval is asked for: nothing is signed, authorized or sent", async () => {
    const { demo, unmount, again } = setup();
    unmount();
    demo.services.locks = null;
    again();
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(/can't make sure a purchase with Credits and MANA is sent only once/)).toBeTruthy();
    expect(screen.queryByTestId("authorize-step")).toBeNull();
    expect(demo.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction")).toEqual([]);
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("while another window holds the manager's grant lock, the sale stops before any credit: nothing authorized or sent", async () => {
    const { demo } = setup();
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const auth = getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address);
    (demo.services.locks as ReturnType<typeof createFakeLocks>).held.add(exactGrantLock(auth, BOOK.buyer));
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    expect(await screen.findByText(/is in progress in another window\. Try again in a moment\. Nothing was charged here\./)).toBeTruthy();
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("an approval another window lost, which can still run, keeps the sale from spending an allowance another grant covers", async () => {
    const { demo } = setup();
    // Another grant covers the gap; the recorded approve (nonce 0, unspent) could still land after a sale spends it.
    demo.chain.allowances.set(managerKey(), 10n ** 21n);
    const auth = getManaSpendingAuthorization(CHAIN.POLYGON, requireContracts(CHAIN.POLYGON).creditsManager!.address);
    const mana = requireContracts(CHAIN.POLYGON).mana.address.toLowerCase();
    localStorage.setItem(
      `dcl-shop-exact-grant:v2:${BOOK.buyer.toLowerCase()}:${CHAIN.POLYGON}:${mana}:${auth.spenderAddress}`,
      JSON.stringify({
        at: Date.now(),
        attempt: "other",
        amount: (13n * 10n ** 17n).toString(),
        to: mana,
        data: encodeExecuteMetaTransaction(metaTxTargetFor(auth)!.metaTx, BOOK.buyer, encodeAuthorizationCall(auth, true, 13n * 10n ** 17n), `0x${"11".repeat(64)}1b`),
        nonce: "0",
      }),
    );
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    // Not ready: the approval step, whose retry within the hold sends nothing.
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    expect(await screen.findByText(/Your approval was sent and is still confirming/, {}, { timeout: 5000 })).toBeTruthy();
    expect(authorizations(demo)).toBe(0);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("an approval whose answer was lost stays pending through Approve and its retry: no second grant, and no credit or sale until it lands", async () => {
    const { demo } = setup();
    demo.relay.state.mode = "fail-after-send";
    await act(async () => fireEvent.click(screen.getByTestId("combined-confirm")));
    await act(async () => fireEvent.click(await screen.findByTestId("authorize-step-action")));
    const pending = /Your approval was sent and is still confirming/;
    expect(await screen.findByText(pending, {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    // It has not landed yet (the fake relay applied it; take back its allowance and its nonce): a retry grants nothing.
    demo.chain.allowances.delete(managerKey());
    demo.chain.nonces.delete(manaNonceKey());
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(await screen.findByText(pending, {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts).toHaveLength(1);
    expect(demo.wallet.requests.some((r) => r.method === "eth_sendTransaction")).toBe(false);
    expect(authorizations(demo)).toBe(0);
    // It lands (its nonce is spent and the allowance set): the retry finds it, grants nothing more, and the purchase goes on.
    demo.chain.allowances.set(managerKey(), 13n * 10n ** 17n);
    demo.chain.nonces.set(manaNonceKey(), 1n);
    demo.relay.state.mode = "ok";
    await act(async () => fireEvent.click(screen.getByTestId("authorize-step-action")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(demo.relay.posts.map(relayedApproval).filter((a) => a !== null)).toHaveLength(1);
    expect(authorizations(demo)).toBe(1);
  });
});

describe("a held split with no transaction to read", () => {
  const CREDIT = `0x${"c1".repeat(32)}`;
  type Listing = (req: { query: URLSearchParams }) => unknown;
  /** Its terms, kept with the hold: what an execution must carry to count as this split. */
  const SALE: SplitSale = {
    buyer: BOOK.buyer.toLowerCase(),
    chainId: CHAIN.POLYGON,
    manager: requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase(),
    creditId: CREDIT,
    creditWei: MANA.toString(),
    gapWei: ((13n * MANA) / 10n).toString(),
    target: BOOK.store.contract.toLowerCase(),
    selector: "0x12345678",
    callData: "0xabcdef",
  };
  const SETTLED_BY = `0x${"ab".repeat(32)}`;
  /**
   * A split held for the store's Rainbow Hat, sent sixteen minutes ago, its credit expiring at `creditExpiresAt`. The node
   * lists its credit as `status` says; SETTLED by `SETTLED_BY`, which the chain shows as this split (`settledBy: "this"`,
   * the default), as another purchase of this credit ("other"), as another account's useCredits ("stranger") or not at all
   * ("none").
   */
  function heldSplit(
    status: { value: "PENDING" | "SETTLED" | "EXPIRED" | null },
    creditExpiresAt: number,
    opts: {
      userPurchases?: Listing;
      attempt?: string;
      txHash?: string;
      settledBy?: "this" | "other" | "stranger" | "none";
      expiryProvenAt?: number;
      /** A sighting noted before the chain's proof was asked, by the local clock alone. */
      expiredSeenAt?: number;
      envelope?: Hex;
      finalizedTimeMs?: number;
    } = {},
  ) {
    const demo = createDemo({
      session: "web3",
      handlers: {
        userPurchases: opts.userPurchases ?? (() => ({
          // As the node lists it: the credit's salt and the line's position.
          purchases: status.value ? [{ id: `${CREDIT}:0`, status: status.value, usdCents: 50, createdAt: 1, txHash: status.value === "SETTLED" ? SETTLED_BY : null }] : [],
          total: status.value ? 1 : 0,
        })),
      },
    });
    const offer = storeMint(demo.session);
    const mixed = presentPayment(offer, demo.session, { creditsBalance: usdCents(50), report: () => {} }).options.find((o) => o.method === "mana")!.mixed as MixedPayment;
    const line = { asset: offer.asset, listing: { acquisition: "store" as const }, display: { name: "Rainbow Hat" } };
    const settledBy = opts.settledBy ?? "this";
    if (settledBy !== "none") {
      const settling = { this: splitSaleTransaction(SALE), other: splitSaleTransaction({ ...SALE, callData: "0x0bad" }), stranger: splitSaleTransaction(SALE, { user: `0x${"cc".repeat(20)}` }) };
      demo.chain.transactions.set(SETTLED_BY, settling[settledBy]);
      demo.chain.receipts.set(SETTLED_BY, "success");
    }
    // Sent sixteen minutes ago, past the hold; the relay lost its answer, so no hash (unless one is given).
    localStorage.setItem(
      `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${splitHoldLine(line.asset)}`,
      JSON.stringify({
        at: Date.now() - 16 * 60 * 1000,
        ...(opts.attempt ? { attempt: opts.attempt } : {}),
        txHash: opts.txHash ?? null,
        chainId: CHAIN.POLYGON,
        creditId: CREDIT,
        creditExpiresAt,
        sale: opts.envelope ? { ...SALE, envelope: opts.envelope } : SALE,
        ...(opts.expiryProvenAt !== undefined ? { expiryProvenAt: opts.expiryProvenAt } : {}),
        ...(opts.expiredSeenAt !== undefined ? { expiredSeenAt: opts.expiredSeenAt } : {}),
      }),
    );
    if (opts.finalizedTimeMs !== undefined) demo.services.finalizedTimeMs = opts.finalizedTimeMs;
    const tree = () => (
      <DemoShell demo={demo} path="/shop/item/x/7">
        <Split line={line} offer={offer} mixed={mixed} />
      </DemoShell>
    );
    const shown = render(tree());
    // The page loaded again: the dialog starts over from the stored record.
    const reload = () => {
      shown.unmount();
      render(tree());
    };
    return Object.assign(demo, { lineId: splitHoldLine(line.asset), reload });
  }
  const nowSeconds = () => Math.floor(Date.now() / 1000);

  it("is not let go by time while its credit can still be spent", async () => {
    heldSplit({ value: "EXPIRED" }, nowSeconds() + 300);
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    expect(screen.getByTestId("combined-check-again")).toBeDisabled();
  });

  it("once its credit expired, the node's record decides: still reserved keeps it held, released lets the item go", async () => {
    const status: { value: "PENDING" | "SETTLED" | "EXPIRED" | null } = { value: "PENDING" };
    const demo = heldSplit(status, nowSeconds() - 1);
    const check = await screen.findByTestId("combined-check-again");
    expect(check).toBeEnabled();
    await act(async () => fireEvent.click(check));
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    status.value = null;
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    // Released unspent: seen so, it is let go only once that has lasted the whole grace.
    status.value = "EXPIRED";
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-check-notice")).toHaveTextContent(/expired unspent/);
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    const clock = vi.spyOn(Date, "now").mockReturnValue(Date.now() + SPLIT_EXPIRY_CONFIRM_MS + 1_000);
    try {
      await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
      expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    } finally {
      clock.mockRestore();
    }
    expect(demo.shop.log.filter((r) => r.name === "userPurchases")).toHaveLength(4);
  });

  it("EXPIRED, its expiry past on this browser's clock but not at the chain's finalized block, notes nothing: held, the grace not started", async () => {
    const expiresAt = nowSeconds() - 60;
    const demo = heldSplit({ value: "EXPIRED" }, expiresAt);
    // A clock running ahead: the finalized block is a second short of the credit's expiry.
    demo.chain.chainTime = expiresAt - 1;
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByText(/expired unspent/)).toBeNull();
    expect(readSplitHoldRecord(BOOK.buyer, demo.lineId)?.expiryProvenAt ?? null).toBeNull();
    // The finalized block reaches it: expiring, its sighting noted from this look.
    demo.chain.chainTime = expiresAt;
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-check-notice")).toHaveTextContent(/expired unspent/);
    expect(readSplitHoldRecord(BOOK.buyer, demo.lineId)?.expiryProvenAt).toEqual(expect.any(Number));
  });

  it("a sighting this browser's clock noted before the chain proved the expiry starts no grace: from the first proven look, held 15 minutes, through a reload", async () => {
    /** Check again clicked, and done reading. */
    const checkAgain = async () => {
      await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
      await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    };
    // A clock an hour ahead of the credit's expiry noted EXPIRED half an hour ago; the finalized block is a second short.
    const expiresAt = nowSeconds() - 60 * 60;
    const legacy = Date.now() - 30 * 60 * 1000;
    const demo = heldSplit({ value: "EXPIRED" }, expiresAt, { attempt: "a1", expiredSeenAt: legacy });
    demo.chain.chainTime = expiresAt - 1;
    await screen.findByTestId("combined-check-again");
    await checkAgain();
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHoldRecord(BOOK.buyer, demo.lineId)).toMatchObject({ expiredSeenAt: legacy, expiryProvenAt: null });
    // The finalized block reaches it: the first proven look starts the grace, and the old sighting doesn't shorten it.
    demo.chain.chainTime = expiresAt;
    await checkAgain();
    expect(screen.getByTestId("combined-check-notice")).toHaveTextContent(/expired unspent/);
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    const proven = readSplitHoldRecord(BOOK.buyer, demo.lineId)!.expiryProvenAt!;
    expect(proven).toBeGreaterThan(legacy);
    demo.reload();
    expect(await screen.findByTestId("combined-sent")).toBeTruthy();
    const clock = vi.spyOn(Date, "now").mockReturnValue(proven + SPLIT_EXPIRY_CONFIRM_MS - 1_000);
    try {
      await checkAgain();
      expect(screen.getByTestId("combined-sent")).toBeTruthy();
      expect(screen.queryByTestId("combined-confirm")).toBeNull();
      clock.mockReturnValue(proven + SPLIT_EXPIRY_CONFIRM_MS);
      await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
      expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    } finally {
      clock.mockRestore();
    }
  });

  it("a finalized time read that hangs gives way: Check again is back once it runs late, the split held and nothing noted", async () => {
    const demo = heldSplit({ value: "EXPIRED" }, nowSeconds() - 60, { finalizedTimeMs: 50 });
    let signal: AbortSignal | undefined;
    demo.chain.finalizedTime = (_chainId, s) => {
      signal = s;
      return new Promise<number>(() => {});
    };
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(signal?.aborted).toBe(true);
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHoldRecord(BOOK.buyer, demo.lineId)?.expiryProvenAt ?? null).toBeNull();
  });

  it("a credit the node says this split spent completes the purchase, never offering it again", async () => {
    heldSplit({ value: "SETTLED" }, nowSeconds() - 1);
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
  });

  it.each([
    ["reverted", "reverted" as const],
    ["not mined yet", null],
  ])("its credit SETTLED in the buyer's own call for another purchase, %s, is no proof it was spent: held, no credit cancelled", async (_, status) => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { settledBy: "other" });
    if (status) demo.chain.receipts.set(SETTLED_BY, status);
    else demo.chain.receipts.delete(SETTLED_BY);
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled(), { timeout: 5000 });
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByText(/spent on another purchase/)).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
  });

  it("a credit the node says another purchase spent: nothing was bought here, nothing to give back, and the item is let go", async () => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { settledBy: "other" });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByText("The Credits this purchase held were spent on another purchase, so nothing was bought here.")).toBeTruthy();
    expect(screen.queryByTestId("combined-success")).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, demo.lineId)).toBeNull();
  });

  it("SETTLED by a transaction that doesn't spend this credit for this buyer (another account's) says nothing: held, never spent elsewhere", async () => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { settledBy: "stranger" });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByText(/spent on another purchase/)).toBeNull();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
  });

  it("Check again stays busy until its outcome is applied: a second press can't put the item back on sale over a success", async () => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { attempt: "a" });
    // The item's lock is granted a moment late, as a browser may: the window in which Check again must stay off.
    const locks = demo.services.locks as unknown as { request: (...args: unknown[]) => Promise<unknown> };
    const request = locks.request.bind(locks);
    let grant!: () => void;
    const late = new Promise<void>((resolve) => (grant = resolve));
    let asked = false;
    locks.request = async (name: unknown, ...rest: unknown[]) => {
      if (String(name).startsWith("dcl-shop-buynow-split:")) {
        asked = true;
        await late;
      }
      return request(name, ...rest);
    };
    const button = await screen.findByTestId("combined-check-again");
    act(() => {
      fireEvent.click(button);
    });
    await waitFor(() => expect(asked).toBe(true));
    // Its outcome is read (spent) and being applied: Check again is off, and a press does nothing.
    expect(screen.getByTestId("combined-check-again")).toBeDisabled();
    fireEvent.click(screen.getByTestId("combined-check-again"));
    await act(async () => grant());
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 30));
    });
    expect(screen.getByTestId("combined-success")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
    expect(demo.shop.log.filter((r) => r.name === "userPurchases")).toHaveLength(1);
  });

  it("SETTLED alone, with no transaction to read, proves the credit was spent, not on what: the split stays held", async () => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { settledBy: "none" });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
  });

  it.each([
    ["its terms signed again (another envelope)", false],
    ["the very bytes it dispatched", true],
  ] as const)("Check again on its hash mined and reverted as %s, its credit still reserved: held, no credit retired", async (_, own) => {
    const HASH = `0x${"5a".repeat(32)}`;
    const mine = splitSaleTransaction(SALE);
    const demo = heldSplit({ value: "PENDING" }, nowSeconds() + 300, { attempt: "a", txHash: HASH, envelope: splitEnvelope(mine.input), settledBy: "none" });
    demo.chain.transactions.set(HASH, own ? mine : splitSaleTransaction(SALE, { signature: `0x${"22".repeat(65)}` }));
    demo.chain.receipts.set(HASH, "reverted");
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByText(/failed on-chain/)).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
    expect(readSplitHold(BOOK.buyer, demo.lineId)).toMatchObject({ attempt: "a", txHash: HASH });
  });

  it.each([
    ["refuses", true],
    ["keeps without a word", false],
  ] as const)("an outcome whose record the storage %s is not applied: Check again says so, and completes once the storage recovers", async (_, throws) => {
    const demo = heldSplit({ value: "SETTLED" }, nowSeconds() - 1, { attempt: "a" });
    const removeItem = Storage.prototype.removeItem;
    const refused = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(function (this: Storage, key: string) {
      if (!key.startsWith("dcl-shop-buynow-split:")) return removeItem.call(this, key);
      if (throws) throw new DOMException("The operation is insecure.", "SecurityError");
    });
    try {
      await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
      expect(await screen.findByTestId("combined-check-notice")).toHaveTextContent("This browser couldn't update its record of this purchase. Check again in a moment.");
      expect(screen.queryByTestId("combined-success")).toBeNull();
      expect(screen.getByTestId("combined-sent")).toBeTruthy();
      expect(readSplitHold(BOOK.buyer, demo.lineId)).toMatchObject({ attempt: "a" });
    } finally {
      refused.mockRestore();
    }
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    await act(async () => fireEvent.click(screen.getByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-success", {}, { timeout: 5000 })).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).toBeNull();
  });

  it("after another surface's dispatch, a FOREIGN hash leaves its unresolved attempt held on the web", async () => {
    // The in-world Shop sent this split and recorded a hash the chain shows as someone else's useCredits.
    const FOREIGN = `0x${"f0".repeat(32)}`;
    const demo = heldSplit({ value: "PENDING" }, nowSeconds() - 1, { attempt: "play-attempt", txHash: FOREIGN });
    demo.chain.transactions.set(FOREIGN, splitSaleTransaction(SALE, { user: `0x${"cc".repeat(20)}` }));
    demo.chain.receipts.set(FOREIGN, "success");
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.queryByTestId("combined-success")).toBeNull();
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).toMatchObject({ attempt: "play-attempt", txHash: FOREIGN });
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(false);
  });

  it("a stale outcome never wipes a newer attempt's record: another tab settled this one and sent anew while Check again read", async () => {
    const newer = { at: Date.now(), attempt: "newer", txHash: null, chainId: CHAIN.POLYGON, creditId: `0x${"0e".repeat(32)}`, creditExpiresAt: nowSeconds() + 300 };
    let key = "";
    const demo = heldSplit({ value: null }, nowSeconds() - 1, {
      attempt: "older",
      userPurchases: () => {
        // While this tab waits on the node, another one settles the older attempt and sends a new split of the item.
        localStorage.setItem(key, JSON.stringify(newer));
        return { purchases: [{ id: `${CREDIT}:0`, status: "EXPIRED", usdCents: 50, createdAt: 1, txHash: null }], total: 1 };
      },
    });
    key = `dcl-shop-buynow-split:v1:${BOOK.buyer.toLowerCase()}:${demo.lineId}`;
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    // The older attempt's outcome (released) is not applied to the newer one: it stays, and is what the dialog shows.
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeDisabled());
    expect(readSplitHold(BOOK.buyer, demo.lineId)).toMatchObject({ attempt: "newer" });
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
  });

  it("a receipt read that fails is no answer: once its credit expired, the node's record of it decides, spent or released", async () => {
    for (const [value, settled] of [
      ["SETTLED", true],
      ["EXPIRED", false],
    ] as const) {
      const own = `0x${"5a".repeat(32)}`;
      // Its credit expired twenty minutes ago, and EXPIRED was seen past that for the whole grace: it decides on this click.
      const demo = heldSplit({ value }, nowSeconds() - 20 * 60, { txHash: own, expiryProvenAt: Date.now() - SPLIT_EXPIRY_CONFIRM_MS - 1_000 });
      // Its own receipt can't be read; the node's evidence (the SETTLED transaction) can.
      const read = demo.chain.receipt;
      demo.chain.receipt = async (chainId, hash) => {
        if (hash.toLowerCase() === own) throw new Error("the RPC is down");
        return read(chainId, hash);
      };
      await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
      if (settled) expect(await screen.findByTestId("combined-success")).toBeTruthy();
      else expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
      expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true);
      expect(readSplitHold(BOOK.buyer, demo.lineId)).toBeNull();
      cleanup();
      localStorage.clear();
    }
  });

  it("a receipt read that fails, and a credit the node does not list, keep the split held", async () => {
    const demo = heldSplit({ value: null }, nowSeconds() - 1, { txHash: `0x${"5a".repeat(32)}` });
    demo.chain.receipt = async () => {
      throw new Error("the RPC is down");
    };
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "userPurchases")).toBe(true));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
  });

  it("Check again says so when another window holds the item, and keeps the hold", async () => {
    const demo = heldSplit({ value: "EXPIRED" }, nowSeconds() - 1);
    (demo.services.locks as ReturnType<typeof createFakeLocks>).held.add(`dcl-shop-buynow-split:${BOOK.buyer.toLowerCase()}:${demo.lineId}`);
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-check-notice")).toHaveTextContent("This purchase is being paid or checked in another window. Check again in a moment.");
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
    expect(screen.queryByTestId("combined-confirm")).toBeNull();
  });

  it("pages the history by the rows the server sent: a server that sends fewer than asked, some of them rows the decoder drops, does not skip the rest", async () => {
    // Every 25th line has a status this page doesn't know: decoded, the first page holds 144 lines of the 150 sent.
    const lines = Array.from({ length: 400 }, (_, n) => ({ id: `0x${n.toString(16).padStart(64, "0")}:0`, status: n % 25 === 0 ? "SOMETHING_NEW" : "SETTLED", usdCents: 10, createdAt: 1, txHash: null }));
    lines[170] = { id: `${CREDIT}:0`, status: "EXPIRED", usdCents: 50, createdAt: 1, txHash: null };
    const demo = heldSplit({ value: null }, nowSeconds() - 20 * 60, {
      expiryProvenAt: Date.now() - SPLIT_EXPIRY_CONFIRM_MS - 1_000,
      // It sends 150 rows a page whatever was asked.
      userPurchases: ({ query }) => {
        const offset = Number(query.get("offset") ?? 0);
        return { purchases: lines.slice(offset, offset + 150), total: lines.length };
      },
    });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    expect(demo.shop.log.filter((r) => r.name === "userPurchases").map((r) => r.query.get("offset"))).toEqual(["0", "150"]);
  });

  it("pages the history by the rows the server sent, so rows the decoder drops neither repeat a page nor end it early", async () => {
    const lines = Array.from({ length: 450 }, (_, n) => ({ id: `0x${n.toString(16).padStart(64, "0")}:0`, status: n % 20 === 0 ? "SOMETHING_NEW" : "SETTLED", usdCents: 10, createdAt: 1, txHash: null }));
    lines[420] = { id: `${CREDIT}:0`, status: "EXPIRED", usdCents: 50, createdAt: 1, txHash: null };
    const demo = heldSplit({ value: null }, nowSeconds() - 20 * 60, {
      expiryProvenAt: Date.now() - SPLIT_EXPIRY_CONFIRM_MS - 1_000,
      userPurchases: ({ query }) => {
        const offset = Number(query.get("offset") ?? 0);
        const limit = Number(query.get("limit") ?? 50);
        return { purchases: lines.slice(offset, offset + limit), total: lines.length };
      },
    });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    expect(demo.shop.log.filter((r) => r.name === "userPurchases").map((r) => r.query.get("offset"))).toEqual(["0", "200", "400"]);
  });

  it("finds its credit past the newest lines: the history is read page by page until it is found", async () => {
    const lines = Array.from({ length: 450 }, (_, n) => ({ id: `0x${n.toString(16).padStart(64, "0")}:0`, status: "SETTLED", usdCents: 10, createdAt: 1, txHash: null }));
    lines[420] = { id: `${CREDIT}:0`, status: "EXPIRED", usdCents: 50, createdAt: 1, txHash: null };
    const demo = heldSplit({ value: null }, nowSeconds() - 20 * 60, {
      expiryProvenAt: Date.now() - SPLIT_EXPIRY_CONFIRM_MS - 1_000,
      userPurchases: ({ query }) => {
        const offset = Number(query.get("offset") ?? 0);
        const limit = Number(query.get("limit") ?? 50);
        return { purchases: lines.slice(offset, offset + limit), total: lines.length };
      },
    });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    expect(await screen.findByTestId("combined-confirm")).toBeEnabled();
    const pages = demo.shop.log.filter((r) => r.name === "userPurchases").map((r) => [r.query.get("offset"), r.query.get("limit")]);
    expect(pages).toEqual([
      ["0", "200"],
      ["200", "200"],
      ["400", "200"],
    ]);
  });

  it("a credit the history does not list, read to its end, keeps the split held", async () => {
    const lines = Array.from({ length: 250 }, (_, n) => ({ id: `0x${n.toString(16).padStart(64, "0")}:0`, status: "SETTLED", usdCents: 10, createdAt: 1, txHash: null }));
    const demo = heldSplit({ value: null }, nowSeconds() - 1, {
      userPurchases: ({ query }) => {
        const offset = Number(query.get("offset") ?? 0);
        return { purchases: lines.slice(offset, offset + 200), total: lines.length };
      },
    });
    await act(async () => fireEvent.click(await screen.findByTestId("combined-check-again")));
    await waitFor(() => expect(demo.shop.log.filter((r) => r.name === "userPurchases")).toHaveLength(2));
    await waitFor(() => expect(screen.getByTestId("combined-check-again")).toBeEnabled());
    expect(screen.getByTestId("combined-sent")).toBeTruthy();
    expect(readSplitHold(BOOK.buyer, demo.lineId)).not.toBeNull();
  });
});
