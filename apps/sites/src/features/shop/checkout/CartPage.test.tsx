// @vitest-environment jsdom
import "../test-setup";
import { act, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import { decodeFunctionData, type Hex } from "viem";
import { ERC20_ABI, MARKETPLACE_ABI } from "@shop/checkout/chain/abi";

import { newCheckout } from "@shop/cart/machine";
import { partitionCart } from "@shop/cart/partition";
import type { CartLine } from "@shop/model/purchase";
import { rarityCardPalette } from "@shop/discovery/lib/rarity";
import { bundleOrder, creatorOrder, storeMint, wearableResale, parcelResale, BOOK } from "@shop/payment/fixtures";
import { marketplaceOn } from "../market/testing-flags";
import CartPage from "./CartPage";
import { lineRule, useCheckout } from "./useCheckout";
import { loadReceipt } from "../history/receipt";
import { batchAuthorization, createFakeLocks, creatorTrade, resaleTrade } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { createDemo, DemoShell, type DemoLine, type DemoScenario } from "./demo";
import { cartPicturesScript } from "@web-core/cartPictures";
import { CART_PICTURES, PRIORITY_LINE_COUNT } from "@shop/cart/pictureConfig";
import { preloaded, preloads, SIGNED_OUT } from "../cart/pictures.test-helper";
import { resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { takeTopUpReturn } from "../credits/returns";
import { RESUME_CART_KEY } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import { registerBoundSigner } from "@shop/market/lib/intentProvider";

function renderCart(s: DemoScenario, tweak?: (demo: ReturnType<typeof createDemo>) => void) {
  const demo = createDemo(s);
  tweak?.(demo);
  const view = render(
    <DemoShell demo={demo} routes={{ "/shop/success": <p>SUCCESS PAGE</p>, "/shop/credits": <p>CREDITS PAGE</p> }}>
      <CartPage />
    </DemoShell>,
  );
  return { demo, ...view };
}

const MIXED: DemoScenario["lines"] = [
  { offer: (s) => storeMint(s), name: "Rainbow Hat" },
  { offer: (s) => wearableResale(s), listing: { tradeId: "trade-resale-1" }, name: "Vintage Jacket" },
];

const walletSettled = () => act(async () => {});

// The summary's primary rail, as upstream's PaymentCtas: the credits button when the balance covers the
// cart, else the credits fallback ("Checkout", which opens a top-up when the balance falls short).
const confirmButton = () => screen.queryByTestId("pay-with-credits") ?? screen.getByTestId("pay-with-credits-topup");

// The wallet reports its account and chain after the first price check, and that re-quotes the cart
// (wallet.revision), so a button can turn enabled, disabled, enabled. Check and click in one
// synchronous step so the click cannot land on the disabled render in between.
async function clickWhenEnabled(button: () => HTMLElement) {
  await waitFor(() => {
    expect(button()).toBeEnabled();
    fireEvent.click(button());
  });
  await act(async () => {});
}

describe("the cart line, drawn as upstream's", () => {
  it("one ready way to pay needs no chooser", async () => {
    renderCart({ session: "web2", lines: [MIXED![0]!] });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    expect(within(mint).queryByTestId("payment-choice")).toBeNull();
    await walletSettled();
  });

  it("a saved method the session no longer offers keeps the chooser, so the buyer can pick again", async () => {
    renderCart({ session: "web2", lines: [{ ...MIXED![0]!, method: "mana" }] });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    expect(within(mint).getByRole("radio", { name: /Credits/ })).toBeTruthy();
    await walletSettled();
  });

  it("the line price and the total are read with their unit", async () => {
    renderCart({ session: "web2", lines: [MIXED![0]!] });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    expect(within(mint).getByText("12 Credits", { selector: ".shop-sr" })).toBeTruthy();
    expect(within(screen.getByTestId("total-credits")).getByText("12 Credits", { selector: ".shop-sr" })).toBeTruthy();
    await walletSettled();
  });

  it("back from a cart opened first (a link, a new tab, the Explorer's memory router) goes to the Shop", async () => {
    const demo = createDemo({ session: "web2", lines: [MIXED![0]!] });
    render(
      <DemoShell demo={demo} routes={{ "/shop/items": <p>ITEMS PAGE</p> }}>
        <CartPage />
      </DemoShell>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Back from the Cart" }));
    expect(await screen.findByText("ITEMS PAGE")).toBeTruthy();
  });

  it("signed out, the mint's only option waits on sign-in, so the chooser stays hidden too", async () => {
    renderCart({ session: "signedOut", lines: [MIXED![0]!] });
    expect(within(screen.getByRole("article", { name: "Rainbow Hat" })).queryByTestId("payment-choice")).toBeNull();
    await walletSettled();
  });

  it("signed out, the summary shows no confirmation group: there is nothing to confirm before sign-in", async () => {
    renderCart({ session: "signedOut", lines: MIXED });
    await walletSettled();
    expect(screen.queryAllByTestId("checkout-group")).toEqual([]);
    expect(screen.getByText("You'll be asked to sign in first.")).toBeTruthy();
  });

  it("the thumbnail is the rarity's tile with its category flap, and the band opens with a back link", async () => {
    renderCart({ session: "web3", lines: [{ ...MIXED![0]!, category: "wearable", wearableCategory: "hat", rarity: "epic" }] });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    const thumb = mint.querySelector<HTMLElement>("[data-thumb]")!;
    expect(thumb.style.getPropertyValue("--tile-stroke")).toBe(rarityCardPalette("epic").stroke);
    expect(thumb.style.getPropertyValue("--tile-bg")).toBe(rarityCardPalette("epic").background);
    expect(within(mint).getByTestId("cart-line-flap").getAttribute("data-size")).toBe("sm");
    expect(within(screen.getByRole("article", { name: "Rainbow Hat" })).getByTestId("cart-line-flap-icon")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Back from the Cart" })).toBeTruthy();
    await walletSettled();
  });

  it("the first lines' pictures load at once, ahead of the other images, and the cart document's head script preloads the same ones", async () => {
    const lines: DemoLine[] = Array.from({ length: PRIORITY_LINE_COUNT + 1 }, (_, n) => ({ offer: (s) => storeMint(s), listing: { tradeId: `trade-${n}` }, name: `Hat ${n}`, thumbnail: `https://example.test/${n}.png` }));
    onTestFinished(() => localStorage.clear());
    renderCart({ session: "signedOut", lines, storage: localStorage });
    const pictures = lines.map((l) => within(screen.getByRole("article", { name: l.name })).getByRole("img", { name: l.name }));
    expect(pictures.map((p) => [p.getAttribute("loading"), p.getAttribute("fetchpriority")])).toEqual([...lines.slice(0, PRIORITY_LINE_COUNT).map(() => ["eager", "high"]), ["lazy", null]]);
    // The script reads the lines back from storage, before any page code: the same lines come first.
    new Function(cartPicturesScript(CART_PICTURES, SIGNED_OUT))();
    onTestFinished(() => preloads().forEach((link) => link.remove()));
    expect(preloaded()).toEqual(pictures.slice(0, PRIORITY_LINE_COUNT).map((p) => p.getAttribute("src")));
    await walletSettled();
  });
});

describe("the cart page", () => {
  it("empty: says so and links to the catalogue", async () => {
    renderCart({ session: "web3", lines: [] });
    expect(screen.getByTestId("cart-empty").textContent).toContain("Nothing here... yet!");
    expect(screen.getByRole("link", { name: "Start shopping" }).getAttribute("href")).toBe("/shop/items");
    await walletSettled();
  });

  it("web3 mixed cart: credits first on the mint, MANA only on the resale, separate totals and groups, then both groups settle", async () => {
    onTestFinished(marketplaceOn());
    const { demo } = renderCart({ session: "web3", lines: MIXED });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    const resale = screen.getByRole("article", { name: "Vintage Jacket" });
    // Upstream's line has no chooser; the resale keeps its MANA-only reason.
    expect(within(mint).queryByTestId("payment-choice")).toBeNull();
    expect(within(resale).queryByRole("radio")).toBeNull();
    expect(within(resale).getByTestId("payment-mana-only").textContent).toContain("This is a resale: the seller is paid in MANA.");
    expect(within(resale).getByTestId("payment-mana-only").textContent).not.toMatch(/credit/i);
    expect(screen.getByTestId("total-credits").textContent).toContain("12");
    expect(screen.getByTestId("total-mana-137").textContent).toMatch(/MANA on Polygon\s*2\s*MANA/);
    // No group before checkout, as upstream; the resale takes the credits rail away, so the button is Checkout.
    expect(screen.queryAllByTestId("checkout-group")).toHaveLength(0);
    expect(screen.queryByTestId("pay-with-credits")).toBeNull();
    expect(screen.getByTestId("pay-with-credits-topup").textContent).toBe("Checkout");

    await clickWhenEnabled(confirmButton);
    const approve = await screen.findByTestId("authorize-step-action");
    // The contract the step names is the marketplace the resale settles on: by the name a person reads, linked to its address.
    expect(screen.getByTestId("authorize-step-contract").textContent).toBe("Decentraland Marketplace");
    expect(screen.getByTestId("authorize-step-contract").getAttribute("href")).toBe(`https://polygonscan.com/address/${BOOK.marketplace.contract}`);
    await act(async () => fireEvent.click(approve));
    await screen.findByText("SUCCESS PAGE");
    expect(demo.cart.getSnapshot().lines).toEqual([]);
    expect(demo.cart.getSnapshot().checkout).toBeNull();
    const auth = demo.shop.log.find((r) => r.name === "authorizeCreditBatch")!;
    expect((auth.body as { items: { usdPriceCents: number }[] }).items).toEqual([{ usdPriceCents: 115, contractAddress: BOOK.collection, itemId: "7" }]);
  });

  it("off the relay's chain, the step asks for the most the sale can pull, and the wallet approves exactly that before the sale", async () => {
    onTestFinished(marketplaceOn());
    // A Polygon resale on an Amoy deployment: the relay runs Amoy only, so the buyer's wallet approves and buys.
    (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { settlementChainId: 80002 };
    onTestFinished(() => void delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__);
    // The direct approval runs under the browser's Web Locks, which jsdom has none of.
    Object.defineProperty(navigator, "locks", { value: createFakeLocks(), configurable: true });
    onTestFinished(() => void Reflect.deleteProperty(navigator, "locks"));
    const { demo } = renderCart({ session: "web3", lines: [MIXED![1]!] }, (demo) => {
      // What the wallet sends mines: an approve sets the allowance it names.
      const request = demo.wallet.request.bind(demo.wallet);
      demo.wallet.request = async (args) => {
        const answer = await request(args);
        if (args.method === "eth_sendTransaction") {
          const tx = (args.params as [{ data: Hex }])[0];
          if (tx.data.startsWith("0x095ea7b3")) {
            const [spender, amount] = decodeFunctionData({ abi: ERC20_ABI, data: tx.data }).args as [string, bigint];
            demo.chain.allowances.set(`137:${BOOK.buyer.toLowerCase()}:${spender.toLowerCase()}`, amount);
          }
          demo.chain.receipts.set(String(answer).toLowerCase(), "success");
        }
        return answer;
      };
    });
    await clickWhenEnabled(confirmButton);
    const approve = await screen.findByTestId("authorize-step-action");
    // The resale's price is set in US dollars: 2 MANA now, and up to 2% more at settlement.
    expect(screen.getByTestId("authorize-step").textContent).toContain("spend up to 2.04 MANA from your wallet");
    expect(screen.getByTestId("authorize-step-pegged")).toBeTruthy();
    await act(async () => fireEvent.click(approve));
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
    const [grant, sale] = demo.wallet.sent;
    expect(decodeFunctionData({ abi: ERC20_ABI, data: grant!.data })).toMatchObject({ functionName: "approve", args: [expect.stringMatching(/^0x/), 2_040_000_000_000_000_000n] });
    expect(decodeFunctionData({ abi: MARKETPLACE_ABI, data: sale!.data }).functionName).toBe("accept");
    expect(demo.wallet.sent).toHaveLength(2);
    expect(demo.relay.posts).toHaveLength(0);
  });

  describe("a cart that changes while the wallet signs", () => {
    /** A covered Credits cart, paid; the wallet holds its signature until released. */
    async function paidAndHeld() {
      const rendered = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
      const { demo } = rendered;
      await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
      demo.wallet.next = "hold";
      await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
      await waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4")).toBe(true), { timeout: 5000 });
      return { demo, lineId: demo.cart.getSnapshot().lines[0]!.id };
    }
    async function release(demo: ReturnType<typeof createDemo>) {
      await act(async () => {
        demo.wallet.release();
        await new Promise((r) => setTimeout(r, 50));
      });
    }

    it("a line removed before the wallet answers: nothing is relayed, and its credit goes back", async () => {
      const { demo, lineId } = await paidAndHeld();
      act(() => demo.cart.removeLines([lineId]));
      expect(demo.cart.getSnapshot().lines).toEqual([]);
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("a change undone before the wallet answers doesn't bring the confirmation back: nothing is relayed", async () => {
      const { demo, lineId } = await paidAndHeld();
      act(() => demo.cart.setQuantity(lineId, 2));
      act(() => demo.cart.setQuantity(lineId, 1));
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
    });

    it("a change undone within one batch, before the page renders again, still ends the confirmation: nothing is relayed", async () => {
      const { demo, lineId } = await paidAndHeld();
      const quantities: (number | undefined)[] = [];
      const off = demo.cart.subscribe(() => quantities.push(demo.cart.getSnapshot().lines[0]?.quantity));
      act(() => {
        demo.cart.setQuantity(lineId, 2);
        demo.cart.setQuantity(lineId, 1);
      });
      off();
      expect(quantities).toEqual([2, 1]);
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("the wallet switching accounts while the sign-in stays: nothing is relayed, and the credit goes back", async () => {
      const { demo } = await paidAndHeld();
      act(() => demo.wallet.emit("accountsChanged", [BOOK.reseller]));
      await waitFor(() => expect(screen.getByText("Your wallet switched accounts")).toBeTruthy());
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("a switch away and back within one batch still ends the confirmation: nothing is relayed", async () => {
      const { demo } = await paidAndHeld();
      act(() => {
        demo.wallet.emit("accountsChanged", [BOOK.reseller]);
        demo.wallet.emit("accountsChanged", [BOOK.buyer]);
      });
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
    });

    it.each([
      ["a disconnect", false],
      ["a disconnect then a reconnect", true],
    ])("%s from the wallet, its account kept: nothing is relayed, and the credit goes back", async (_case, reconnect) => {
      const { demo } = await paidAndHeld();
      act(() => {
        demo.wallet.emit("disconnect", { code: 1011, message: "Disconnected" });
        if (reconnect) demo.wallet.emit("connect", { chainId: "0x89" });
      });
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("older MetaMask's transient disconnect (1013) keeps the confirmation: the purchase is relayed", async () => {
      const { demo } = await paidAndHeld();
      act(() => demo.wallet.emit("disconnect", { code: 1013, message: "Try again later" }));
      await release(demo);
      await waitFor(() => expect(demo.relay.posts).toHaveLength(1), { timeout: 5000 });
    });

    it("a transient disconnect followed by an account change still ends the confirmation: nothing is relayed", async () => {
      const { demo } = await paidAndHeld();
      act(() => {
        demo.wallet.emit("disconnect", { code: 1013, message: "Try again later" });
        demo.wallet.emit("accountsChanged", [BOOK.reseller]);
      });
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("a disconnect while no purchase runs ends nothing: the next purchase goes through", async () => {
      const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
      await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
      act(() => demo.wallet.emit("disconnect", { code: 1011, message: "Disconnected" }));
      await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
      await waitFor(() => expect(demo.relay.posts).toHaveLength(1), { timeout: 5000 });
    });

    it("the stock running out at the same price before the wallet answers: nothing is relayed, and the credit goes back", async () => {
      onTestFinished(marketplaceOn());
      let soldOut = false;
      const { demo } = renderCart({ session: "web3", lines: [MIXED[0]!] }, (d) => {
        const read = d.services.fetchOffers!;
        d.services.fetchOffers = async (ls, signal) => {
          const offers = await read(ls, signal);
          return soldOut ? Object.fromEntries(Object.entries(offers).map(([id, o]) => [id, o ? { ...o, available: 0 } : o])) : offers;
        };
      });
      await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
      demo.wallet.next = "hold";
      await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
      await waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4")).toBe(true), { timeout: 5000 });
      soldOut = true;
      // Another item added to the cart has the cart check its prices again; the reviewed line keeps its price.
      const other = wearableResale(demo.session);
      act(() => demo.cart.add({ asset: other.asset, listing: { tradeId: "trade-resale-1" }, display: { name: "Other" }, seen: other }));
      await waitFor(() => expect(screen.getByRole("article", { name: "Rainbow Hat" }).textContent).toMatch(/out of stock|only 0 left/i));
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });

    it("Resume keeps the same contract: the wallet switching accounts before it answers relays nothing", async () => {
      const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], checkout: seeded("failed") });
      demo.wallet.next = "hold";
      await clickWhenEnabled(() => screen.getByTestId("resume-checkout"));
      await waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4")).toBe(true), { timeout: 5000 });
      act(() => demo.wallet.emit("accountsChanged", [BOOK.reseller]));
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
    });

    /**
     * MIXED (a store mint and a resale), paid from Confirm or Resume, with the resale's listing replaced at settlement:
     * the mint's group runs alone and the wallet holds its signature. Only then does the price check that settlement
     * asked for land, and it finds the resale gone.
     */
    async function mintHeldWhileTheStaleResaleRequotes(start: "confirm" | "resume") {
      onTestFinished(marketplaceOn());
      let settledStale = false;
      let landRequote = () => {};
      const requote = new Promise<void>((r) => (landRequote = r));
      const { demo } = renderCart(
        {
          session: "web3",
          lines: MIXED,
          ...(start === "resume" ? { checkout: seededMixed() } : {}),
          resolvers: {
            trade: async (line) => {
              if (line.listing.tradeId !== "trade-resale-1") return null;
              settledStale = true;
              return resaleTrade({ id: "trade-resale-2" });
            },
          },
        },
        (d) => {
          const read = d.services.fetchOffers!;
          d.services.fetchOffers = async (ls, signal) => {
            const offers = await read(ls, signal);
            if (!settledStale) return offers;
            await requote;
            return Object.fromEntries(Object.entries(offers).map(([id, o]) => [id, o && o.asset.token.kind === "item" ? o : null]));
          };
        },
      );
      demo.wallet.next = "hold";
      await clickWhenEnabled(start === "resume" ? () => screen.getByTestId("resume-checkout") : confirmButton);
      await waitFor(() => expect(demo.wallet.requests.some((r) => r.method === "eth_signTypedData_v4")).toBe(true), { timeout: 5000 });
      await act(async () => landRequote());
      await within(screen.getByRole("article", { name: "Vintage Jacket" })).findByText("No longer available: sold or removed.");
      const mint = demo.cart.getSnapshot().lines.find((l) => l.display.name === "Rainbow Hat")!;
      return { demo, mintId: mint.id };
    }

    it.each(["confirm", "resume"] as const)("a line settlement leaves out doesn't end the groups that run (%s): the mint is relayed and bought", async (start) => {
      const { demo } = await mintHeldWhileTheStaleResaleRequotes(start);
      await release(demo);
      await waitFor(() => expect(demo.relay.posts).toHaveLength(1), { timeout: 5000 });
      await waitFor(() => expect(demo.cart.getSnapshot().lines.map((l) => l.display.name)).toEqual(["Vintage Jacket"]), { timeout: 5000 });
    });

    it("a change to the line that still runs ends the confirmation as before: nothing is relayed, and the credit goes back", async () => {
      const { demo, mintId } = await mintHeldWhileTheStaleResaleRequotes("confirm");
      act(() => demo.cart.setQuantity(mintId, 2));
      await release(demo);
      expect(demo.relay.posts).toHaveLength(0);
      expect(demo.wallet.sent).toHaveLength(0);
      expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    });
  });

  /** MIXED's two groups, left failed by an earlier checkout. */
  function seededMixed(): DemoScenario["checkout"] {
    return (_lines, cart) => {
      const session = { kind: "web3", wallet: BOOK.buyer } as const;
      const offers = [storeMint(session), wearableResale(session)];
      const part = partitionCart(cart.getSnapshot().lines.map((line, i) => ({ line, offer: offers[i]! })), session);
      const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
      state.groups = state.groups.map((g) => ({ ...g, status: "failed", attempts: 1, failure: { kind: "rejected", message: "You cancelled the request in your wallet." } }));
      return state;
    };
  }

  it("a covered credits cart pays from one Checkout button, and the line has no chooser", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
    await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
    expect(screen.getByTestId("pay-with-credits").textContent).toBe("Checkout");
    expect(within(screen.getByRole("article", { name: "Rainbow Hat" })).queryByTestId("payment-choice")).toBeNull();
    expect(screen.queryByText(/Your Credits/)).toBeNull();
  });

  it("quantities: a mint steps up to the server's stock; a token has no stepper", async () => {
    const { demo } = renderCart({ session: "web3", lines: MIXED });
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    fireEvent.click(within(mint).getByRole("button", { name: "More Rainbow Hat" }));
    expect(demo.cart.getSnapshot().lines[0]!.quantity).toBe(2);
    expect(screen.getByTestId("total-credits").textContent).toContain("24");
    expect(within(screen.getByRole("article", { name: "Vintage Jacket" })).queryByRole("group", { name: /Quantity/ })).toBeNull();
    await walletSettled();
  });

  it("price-check outage: the choices stay, the reason is shown, nothing can be bought", async () => {
    renderCart({ session: "web3", lines: MIXED, offers: "outage" });
    expect(screen.getByRole("alert", { name: "" }).textContent ?? "").toBeDefined();
    expect(screen.getByText("Prices can't be checked right now")).toBeTruthy();
    expect(confirmButton()).toBeDisabled();
    await walletSettled();
  });

  it("no quote route and lines added from a card: each line still shows the rule's choices, unavailable, never 'Checking'", () => {
    onTestFinished(marketplaceOn());
    const fromCards: DemoScenario["lines"] = MIXED!.map((l) => ({ ...l, category: "wearable", unseen: true }));
    for (const session of ["web3", "web2"] as const) {
      const { unmount } = renderCart({ session, lines: fromCards, offers: "outage" });
      expect(screen.queryByText("Checking the price…")).toBeNull();
      const mint = screen.getByRole("article", { name: "Rainbow Hat" });
      expect(within(mint).getByRole("radio", { name: /Credits/ })).toBeChecked();
      expect(within(mint).queryAllByRole("radio", { name: /MANA/ })).toHaveLength(session === "web3" ? 1 : 0);
      expect(within(mint).getAllByText("The Credits price is unavailable right now. Try again in a moment.")).toHaveLength(1);
      const resale = screen.getByRole("article", { name: "Vintage Jacket" });
      if (session === "web3") {
        expect(within(resale).getByTestId("payment-mana-only").textContent).toContain("This is a resale: the seller is paid in MANA.");
        expect(within(resale).getByTestId("payment-mana-only").textContent).not.toMatch(/credit/i);
      } else {
        // A web2 session never has the Marketplace (market/access.tsx): the resale is only removable.
        expect(within(resale).getByText("Resales can't be bought in the Shop right now. Remove it to continue.")).toBeTruthy();
        expect(within(resale).queryByTestId("payment-mana-only")).toBeNull();
      }
      expect(confirmButton()).toBeDisabled();
      unmount();
    }
  });

  it("the quote route failing is a retryable outage, never a switch of method", async () => {
    renderCart({ session: "web3", lines: MIXED, offers: "failing" });
    await screen.findByRole("button", { name: "Try again" });
    expect(confirmButton()).toBeDisabled();
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
  });

  it("a Credits quote outage is an outage with a retry, said once per line, never a change to accept or a method to re-choose", async () => {
    const outage = (s: Parameters<typeof storeMint>[0]) => {
      const offer = storeMint(s);
      return { ...offer, quotes: offer.quotes.filter((q) => q.method !== "credits"), unavailable: [{ method: "credits" as const, missing: "manaUsdRate" as const }] };
    };
    renderCart({ session: "web2", lines: [{ offer: outage, name: "Rainbow Hat" }, MIXED[1]!] });
    await screen.findByText("The Credits price is unavailable right now");
    expect(screen.queryByText("Something changed since you added it")).toBeNull();
    const blockers = within(screen.getByRole("list", { name: "Why you can't confirm yet" })).getAllByRole("listitem").map((li) => li.textContent);
    expect(blockers).toContain("The Credits price is unavailable right now. Try again in a moment.");
    expect(blockers.join(" ")).not.toMatch(/Choose how to pay|Prices or availability changed|Accept the new prices/);
    const mint = screen.getByRole("article", { name: "Rainbow Hat" });
    expect(within(mint).getAllByText(/The Credits price is unavailable right now/)).toHaveLength(1);
    expect(confirmButton()).toBeDisabled();
  });

  it("stale price: the change is shown and must be accepted before confirming", async () => {
    onTestFinished(marketplaceOn());
    renderCart({ session: "web3", lines: MIXED, offers: "repriced" });
    await screen.findByRole("button", { name: "Accept the changes" });
    expect(await within(screen.getByRole("article", { name: "Rainbow Hat" })).findByText(/Price changed from 12 Credits to 14 Credits/)).toBeTruthy();
    expect(confirmButton()).toBeDisabled();
    fireEvent.click(await screen.findByRole("button", { name: "Accept the changes" }));
    await waitFor(() => expect(confirmButton()).toBeEnabled());
  });

  it("sold listing: the line says it is gone and the cart cannot be confirmed with it", async () => {
    renderCart({ session: "web3", lines: MIXED, offers: "sold" });
    await within(screen.getByRole("article", { name: "Rainbow Hat" })).findByText("No longer available: sold or removed.");
    expect(confirmButton()).toBeDisabled();
  });

  it("web2: a resale saved earlier is the Marketplace's, never a web2 session's: noted, unpriced, and in the way until removed", async () => {
    // Even with the rollout on: the Marketplace needs a web3 wallet session (market/access.tsx).
    onTestFinished(marketplaceOn());
    renderCart({ session: "web2", lines: MIXED });
    const resale = screen.getByRole("article", { name: "Vintage Jacket" });
    expect(within(resale).getByText("Resales can't be bought in the Shop right now. Remove it to continue.")).toBeTruthy();
    expect(within(resale).queryByRole("button", { name: "How to pay with MANA" })).toBeNull();
    const blockers = await screen.findByRole("list", { name: "Why you can't confirm yet" });
    expect(blockers.textContent).toContain("Resales can't be bought in the Shop right now. Remove them to continue.");
    expect(confirmButton()).toBeDisabled();
    // Removed, the rest of the cart checks out on credits.
    fireEvent.click(within(resale).getByRole("button", { name: "Remove Vintage Jacket" }));
    await waitFor(() => expect(confirmButton()).toBeEnabled());
    expect(within(screen.getByRole("article", { name: "Rainbow Hat" })).queryByRole("radio", { name: /MANA/ })).toBeNull();
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
  });

  it("web3 while access is still pending: a resale waits, unpriced and unpaid, and is never called removable", async () => {
    // The rollout is on; the session is still being read back, so the Marketplace's access is pending.
    onTestFinished(marketplaceOn());
    renderCart({ session: "web3", lines: MIXED, resolving: true });
    const resale = screen.getByRole("article", { name: "Vintage Jacket" });
    expect(within(resale).getByText("Checking the price…")).toBeTruthy();
    expect(screen.queryByText(/Remove (it|them) to continue/)).toBeNull();
    const blockers = await screen.findByRole("list", { name: "Why you can't confirm yet" });
    expect(blockers.textContent).toContain("Checking prices and availability…");
    expect(confirmButton()).toBeDisabled();
    // The count is what the total prices: the waiting resale is in neither.
    expect(screen.getByText(/^Total: 1 item$/)).toBeTruthy();
  });

  it("web3 without the rollout: a resale saved earlier is not priced or bought, and blocks the checkout until removed", async () => {
    renderCart({ session: "web3", lines: MIXED });
    const resale = screen.getByRole("article", { name: "Vintage Jacket" });
    expect(within(resale).getByText("Resales can't be bought in the Shop right now. Remove it to continue.")).toBeTruthy();
    const blockers = await screen.findByRole("list", { name: "Why you can't confirm yet" });
    expect(blockers.textContent).toContain("Remove them to continue.");
    expect(confirmButton()).toBeDisabled();
    // Only the hat is priced: the resale counts in neither the units nor the total.
    expect(screen.getByText(/^Total: 1 item$/)).toBeTruthy();
    fireEvent.click(within(resale).getByRole("button", { name: "Remove Vintage Jacket" }));
    await waitFor(() => expect(confirmButton()).toBeEnabled());
  });

  it("the MANA rail moves the cart to MANA and checks out only once the cart has re-priced on it", async () => {
    let release = () => {};
    const gate = new Promise<void>((r) => (release = r));
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
      const fetchOffers = d.services.fetchOffers!;
      // The MANA re-price waits on the test, so a checkout that does not wait for it would start first.
      d.services.fetchOffers = async (lines, signal) => {
        if (lines.some((l) => l.method === "mana")) await gate;
        return fetchOffers(lines, signal);
      };
    });
    await waitFor(() => expect(screen.getByTestId("pay-with-mana")).toBeEnabled());
    expect(screen.getByTestId("pay-with-credits").textContent).toBe("Buy with Credits");
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    expect(demo.cart.getSnapshot().lines[0]!.method).toBe("mana");
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(screen.getByTestId("pay-with-mana")).toBeDisabled();
    await act(async () => release());
    expect(await screen.findByTestId("authorize-step-action")).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
  });

  it("the Credits rail on lines left on MANA re-prices them and stops: the buyer sees the Credits total before paying", async () => {
    const order = { offer: (s: Parameters<typeof creatorOrder>[0]) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" as const };
    const { demo } = renderCart({ session: "web3", lines: [order] }, (d) => d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n));
    await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
    expect(demo.cart.getSnapshot().lines[0]!.method).toBe("credits");
    expect(await screen.findByTestId("cart-repriced")).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
    // The second press pays what is now on screen.
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(true));
  });

  it("a MANA price that moved during the rail's re-price stops the checkout on the change, with nothing authorized", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
      const fetchOffers = d.services.fetchOffers!;
      d.services.fetchOffers = async (lines, signal) => {
        const out = await fetchOffers(lines, signal);
        if (!lines.some((l) => l.method === "mana")) return out;
        return Object.fromEntries(
          Object.entries(out).map(([id, o]) => [id, o && { ...o, quotes: o.quotes.map((q) => (q.method === "mana" ? { ...q, amount: (q.amount + 10n ** 17n) as typeof q.amount } : q)) }]),
        );
      };
    });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    expect(await screen.findByRole("button", { name: "Accept the changes" })).toBeTruthy();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.wallet.requests.some((r) => r.method === "eth_sendTransaction")).toBe(false);
  });

  it("an outage during the rail's re-price ends the wait: the outage is said and nothing is bought", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
      const fetchOffers = d.services.fetchOffers!;
      d.services.fetchOffers = async (lines, signal) => {
        if (lines.some((l) => l.method === "mana")) throw new Error("quote route unavailable");
        return fetchOffers(lines, signal);
      };
    });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    await screen.findByRole("button", { name: "Try again" });
    // The wait is over: no button still says it is working.
    await waitFor(() => expect(screen.queryByText("Working…")).toBeNull());
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
  });

  it("MANA the wallet holds but too little of: a disabled MANA button with its reason attached", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 1n));
    const disabled = await screen.findByTestId("pay-with-mana-disabled");
    expect(disabled).toBeDisabled();
    const note = screen.getByTestId("mana-shortfall-note");
    expect(note.textContent).toBe("Not enough MANA");
    expect(disabled.getAttribute("aria-describedby")).toBe(note.id);
  });

  it("a balance that cannot be read says so and offers no credits fallback to guess with", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], handlers: { userCredits: () => ({ status: 500, body: { error: "down" } }) } });
    expect(await screen.findByTestId("cart-balance-unknown")).toBeTruthy();
    expect(screen.queryByTestId("pay-with-credits")).toBeNull();
    expect(screen.queryByTestId("pay-with-credits-topup")).toBeNull();
  });

  it("a cart that changes under the rail's wait ends the wait: the lines are locked while it runs, and nothing is bought", async () => {
    let release = () => {};
    const gate = new Promise<void>((r) => (release = r));
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
      const fetchOffers = d.services.fetchOffers!;
      d.services.fetchOffers = async (lines, signal) => {
        if (lines.some((l) => l.method === "mana")) await gate;
        return fetchOffers(lines, signal);
      };
    });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    expect(within(screen.getByRole("article", { name: "Order" })).getByRole("button", { name: /Remove/ })).toBeDisabled();
    // Another tab (or an account switch) changes the cart while the re-price is out.
    const id = demo.cart.getSnapshot().lines[0]!.id;
    await act(async () => demo.cart.setQuantity(id, 2));
    await waitFor(() => expect(screen.queryByText("Working…")).toBeNull());
    await act(async () => release());
    await walletSettled();
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
  });

  it("a rail pressed while a sign-in resume is armed starts one checkout, not two", async () => {
    sessionStorage.setItem(RESUME_CART_KEY, "1");
    let settled = 0;
    try {
      renderCart({
        session: "web3",
        lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }],
        balanceCents: 30,
        resolvers: {
          trade: async () => {
            settled++;
            return creatorTrade();
          },
        },
      }, (d) => d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n));
      await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
      expect(await screen.findByTestId("authorize-step-action")).toBeTruthy();
      await walletSettled();
      expect(settled).toBe(1);
    } finally {
      sessionStorage.removeItem(RESUME_CART_KEY);
    }
  });

  it("the MANA rail on lines already on MANA pays at once: the MANA total is the one on screen", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" }] }, (d) =>
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n),
    );
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    expect(await screen.findByTestId("authorize-step-action")).toBeTruthy();
    expect(screen.queryByTestId("cart-repriced")).toBeNull();
  });

  it("lines left on MANA with too few credits: Checkout puts them back on credits and offers the top-up, never a silent no-op", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" }], balanceCents: 30 });
    // Neither balance pays: no credits rail (whatever the line is set to), no MANA held, so the fallback stays.
    await waitFor(() => expect(screen.getByTestId("pay-with-credits-topup")).toBeEnabled());
    expect(screen.queryByTestId("pay-with-credits")).toBeNull();
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    expect(within(await screen.findByTestId("cart-checkout")).getByRole("heading", { name: "Buy Credits and Items" })).toBeTruthy();
    expect(demo.cart.getSnapshot().lines[0]!.method).toBeNull();
  });

  // A web2 (managed) account holding MANA pays it on a credits-eligible Polygon line, relayed (its in-app signer signs
  // EIP-712 data and holds no gas). A MANA-only line still asks for a web3 wallet whatever it holds.
  const HELD = (d: ReturnType<typeof createDemo>) => d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 21n);
  const METHOD_NOT_ALLOWED = "Some items can't be paid the way they're set. Choose how to pay for them.";
  const signedOrSent = (d: ReturnType<typeof createDemo>) =>
    d.wallet.requests.filter((r) => r.method === "eth_signTypedData_v4" || r.method === "eth_sendTransaction").length;

  it("web2 holding MANA: the MANA rail buys a Polygon creator order through the relay, the allowance asked first, never from the wallet", async () => {
    const { demo } = renderCart({ session: "web2", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, HELD);
    await clickWhenEnabled(() => screen.getByTestId("pay-with-mana"));
    // The in-app signer signs nothing unasked: the allowance waits on the Authorize step, as a wallet's does.
    const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 });
    expect(demo.relay.posts).toHaveLength(0);
    await act(async () => fireEvent.click(approve));
    // The purchase completes: not the allowance alone, but the sale relayed to the Marketplace.
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
    const targets = demo.relay.posts.map((b) => (b as { transactionData?: { params?: [string, string] } }).transactionData?.params?.[0]?.toLowerCase());
    expect(targets.at(-1)).toBe(BOOK.marketplace.contract.toLowerCase());
    expect(demo.wallet.requests.some((r) => r.method === "eth_sendTransaction")).toBe(false);
  });

  it("web2: a MANA group waits, with its reason, while the relay is off or the balance doesn't cover it or can't be read", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const bundle: DemoLine = { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" };
    const held = async (setup: (demo: ReturnType<typeof createDemo>) => void, reason: RegExp) => {
      const demo = createDemo({ session: "web2", lines: [bundle], resolvers: { trade: async () => whole } });
      setup(demo);
      const { result } = renderHook(() => useCheckout({ autoConfirm: true }), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
      await waitFor(() => expect(result.current.blockers.some((b) => reason.test(b))).toBe(true));
      expect(result.current.canConfirm).toBe(false);
      expect(result.current.canResume).toBe(false);
      await new Promise((r) => setTimeout(r, 300));
      // nothing approved, relayed or sent
      expect(screen.queryByTestId("authorize-step-action")).toBeNull();
      expect(demo.relay.posts).toHaveLength(0);
      expect(signedOrSent(demo)).toBe(0);
    };
    // the relay off: a web2 account's signer can't pay MANA at all
    await held((d) => {
      HELD(d);
      d.services.gasless = false;
    }, /Paying in MANA isn't available/);
    // a settled zero balance
    await held(() => {}, /doesn't cover the items paid in MANA/);
    // a balance read that fails
    await held((d) => {
      const call = d.chain.call.bind(d.chain);
      d.chain.call = async (chainId, to, data) => {
        if (data.startsWith("0x70a08231")) throw new Error("rpc down");
        return call(chainId, to, data);
      };
    }, /couldn't be read/);
  });

  it("web2: the MANA groups together must fit the balance; one balance covering each alone doesn't do", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    // a 2 MANA bundle and a 2.3 MANA store mint: two groups, 4.3 MANA together
    const lines: DemoLine[] = [
      { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
      { offer: (s) => storeMint(s), name: "Hat", method: "mana" },
    ];
    const withMana = async (wei: bigint, autoConfirm: boolean) => {
      const demo = createDemo({ session: "web2", lines, resolvers: { trade: async () => whole } });
      demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, wei);
      const { result } = renderHook(() => useCheckout({ autoConfirm }), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
      await waitFor(() => expect(result.current.manaBalance).toBe(wei));
      await waitFor(() => expect(result.current.partition?.groups.filter((g) => g.key.method === "mana")).toHaveLength(2));
      return { demo, result };
    };
    // 3 MANA covers each group alone but not both: both wait, and nothing is approved
    const short = await withMana(3n * 10n ** 18n, true);
    await waitFor(() => expect(short.result.current.blockers.some((b) => /doesn't cover the items paid in MANA/.test(b))).toBe(true));
    expect(short.result.current.canConfirm).toBe(false);
    expect(short.result.current.canResume).toBe(false);
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(short.demo.relay.posts).toHaveLength(0);
    // 5 MANA covers both (no automatic run here, so the confirmation stays open to read)
    const enough = await withMana(5n * 10n ** 18n, false);
    await waitFor(() => expect(enough.result.current.canConfirm).toBe(true));
    expect(enough.result.current.blockers).toEqual([]);
  });

  it("web2: MANA it can't cover leaves the Credits rail free, which buys the line in Credits with no MANA approval", async () => {
    const { demo } = renderCart({ session: "web2", lines: [{ offer: (s) => storeMint(s), name: "Hat", method: "mana" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 18n);
    });
    // the reason shows, and the Credits rail stays pressable
    await screen.findByText(/doesn't cover the items paid in MANA/);
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
    // the line moves to Credits and the cart re-prices: the new total is confirmed with a second press
    await screen.findByTestId("cart-repriced", undefined, { timeout: 5000 });
    expect(screen.queryByText(/doesn't cover the items paid in MANA/)).toBeNull();
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits"));
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(true);
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.wallet.requests.some((r) => r.method === "eth_sendTransaction")).toBe(false);
  });

  it("web2 with a line whose default is MANA waits for its MANA read instead of calling it failed", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    // no saved method: a bundle's only way to pay, and so its default, is MANA
    const demo = createDemo({ session: "web2", lines: [{ offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle" }], resolvers: { trade: async () => whole } });
    HELD(demo);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => (release = resolve));
    const call = demo.chain.call.bind(demo.chain);
    demo.chain.call = async (chainId, to, data) => {
      if (data.startsWith("0x70a08231")) await pending;
      return call(chainId, to, data);
    };
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(Object.keys(result.current.views ?? {})).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(result.current.review.kind).toBe("checking");
    expect(result.current.blockers.some((b) => /couldn't be read/.test(b))).toBe(false);
    release();
    await waitFor(() => expect(result.current.canConfirm).toBe(true));
  });

  it("web2: a resume counts only the MANA groups it can still dispatch", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    // reloaded with the 2 MANA bundle confirmed, its line not yet removed, and the 2.3 MANA mint idle; 2.3 MANA left
    const demo = createDemo({
      session: "web2",
      lines: [
        { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
        { offer: (s) => storeMint(s), name: "Hat", method: "mana" },
      ],
      resolvers: { trade: async () => whole },
      checkout: (_lines, cart) => {
        const [bundle, hat] = cart.getSnapshot().lines as [CartLine, CartLine];
        const part = partitionCart([{ line: bundle, offer: bundleOrder(session) }, { line: hat, offer: storeMint(session) }], session, { manaBalance: 10n ** 21n as never });
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "reloaded");
        const b = state.groups.findIndex((g) => g.key.call.kind === "accept");
        state.groups[b] = { ...state.groups[b]!, status: "confirmed", txHash: `0x${"ab".repeat(32)}`, attempts: 1 };
        return state;
      },
    });
    demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 23n * 10n ** 17n);
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(result.current.manaBalance).toBe(23n * 10n ** 17n));
    await waitFor(() => expect(result.current.partition?.groups.filter((g) => g.key.method === "mana")).toHaveLength(2));
    // the confirmed bundle spends nothing more: the 2.3 MANA mint is covered, and nothing holds the resume for MANA
    await waitFor(() => expect(result.current.blockers.some((b) => /MANA/.test(b))).toBe(false));
    await waitFor(() => expect(result.current.canResume).toBe(true));
  });

  it("web2: a reload after the last confirmation buys nothing again, and clears the bought line", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    const demo = createDemo({
      session: "web2",
      lines: [{ offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" }],
      resolvers: { trade: async () => whole },
      checkout: (_lines, cart) => {
        const [bundle] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: bundle, offer: bundleOrder(session) }], session, { manaBalance: 10n ** 21n as never });
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "reloaded");
        state.groups[0] = { ...state.groups[0]!, status: "confirmed", txHash: `0x${"cd".repeat(32)}`, attempts: 1 };
        return state;
      },
    });
    demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 18n);
    renderHook(() => useCheckout({ autoConfirm: true }), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(demo.cart.getSnapshot().lines).toEqual([]));
    expect(demo.cart.getSnapshot().checkout).toBeNull();
    await new Promise((r) => setTimeout(r, 300));
    expect(screen.queryByTestId("authorize-step-action")).toBeNull();
    expect(demo.relay.posts).toHaveLength(0);
    expect(signedOrSent(demo)).toBe(0);
  });

  it("web2: a resume counts the interrupted checkout's groups alone, not a line added since", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    // the interrupted checkout holds the 2.3 MANA mint alone; the 2 MANA bundle was added after; 2.3 MANA left
    const demo = createDemo({
      session: "web2",
      lines: [
        { offer: (s) => storeMint(s), name: "Hat", method: "mana" },
        { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
      ],
      resolvers: { trade: async () => whole },
      checkout: (_lines, cart) => {
        const [hat] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: hat, offer: storeMint(session) }], session, { manaBalance: 10n ** 21n as never });
        return newCheckout(BOOK.buyer, part.groups, Date.now(), "interrupted");
      },
    });
    demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 23n * 10n ** 17n);
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(result.current.partition?.groups.filter((g) => g.key.method === "mana")).toHaveLength(2));
    // the resume sends the mint alone, which the balance covers; a fresh confirmation of both doesn't fit
    await waitFor(() => expect(result.current.canResume).toBe(true));
    expect(result.current.canConfirm).toBe(false);
    expect(result.current.blockers.some((b) => /doesn't cover the items paid in MANA/.test(b))).toBe(true);
  });

  it("a resume sends the interrupted checkout's own lines, not a mint added since on the same store", async () => {
    const session = { kind: "web2", account: BOOK.buyer } as const;
    // the interrupted checkout holds mint 7 alone; mint 8, on the same store (the same settlement key), was added after
    const lines: DemoLine[] = [
      { offer: (s) => storeMint(s, "wearable", 7n), name: "Hat 7", method: "mana" },
      { offer: (s) => storeMint(s, "wearable", 8n), name: "Hat 8", method: "mana" },
    ];
    const seeded = (wei: bigint) => {
      const demo = createDemo({
        session: "web2",
        lines,
        checkout: (_lines, cart) => {
          const [seven] = cart.getSnapshot().lines as [CartLine];
          const part = partitionCart([{ line: seven, offer: storeMint(session, "wearable", 7n) }], session, { manaBalance: 10n ** 21n as never });
          return newCheckout(BOOK.buyer, part.groups, Date.now(), "interrupted");
        },
      });
      demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, wei);
      return demo;
    };
    // 2.3 MANA covers mint 7 alone: the resume may run, a fresh confirmation of both may not
    const exact = seeded(23n * 10n ** 17n);
    const held = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={exact}>{children}</DemoShell> });
    await waitFor(() => expect(held.result.current.canResume).toBe(true));
    expect(held.result.current.canConfirm).toBe(false);
    held.unmount();
    // with 5 MANA, the buyer's Resume buys mint 7 and leaves mint 8 in the cart
    const funded = seeded(5n * 10n ** 18n);
    render(<DemoShell demo={funded}><CartPage /></DemoShell>);
    await clickWhenEnabled(() => screen.getByRole("button", { name: "Resume" }));
    const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 }).catch(() => null);
    if (approve) await act(async () => fireEvent.click(approve));
    await waitFor(() => expect(funded.cart.getSnapshot().lines.map((l) => l.display.name)).toEqual(["Hat 8"]), { timeout: 8000 });
    // the relayed store sale carries item 7 alone (each id is a 32-byte word of its calldata)
    const word = (n: number) => n.toString(16).padStart(64, "0");
    const sale = funded.relay.posts
      .map((b) => (b as { transactionData?: { params?: [string, string] } }).transactionData?.params)
      .find((p) => p?.[0]?.toLowerCase() === BOOK.store.contract.toLowerCase())?.[1]
      ?.toLowerCase();
    expect(sale).toBeDefined();
    expect(sale).toContain(word(7));
    expect(sale).not.toContain(word(8));
  }, 20_000);

  it("a resume on the stored method receipts its line even after the cart moved it to another method", async () => {
    const session = { kind: "web3", wallet: BOOK.buyer } as const;
    // mint 7 interrupted on MANA, then switched to Credits in the cart: the resume runs the stored MANA sale
    const demo = createDemo({
      session: "web3",
      lines: [{ offer: (s) => storeMint(s, "wearable", 7n), name: "Hat 7", method: "mana" }],
      checkout: (_lines, cart) => {
        const [seven] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: seven, offer: storeMint(session, "wearable", 7n) }], session);
        return newCheckout(BOOK.buyer, part.groups, Date.now(), "interrupted");
      },
    });
    demo.chain.allowances.set(`137:${BOOK.buyer.toLowerCase()}:${BOOK.store.contract.toLowerCase()}`, 10n ** 30n);
    render(<DemoShell demo={demo}><CartPage /></DemoShell>);
    const seven = demo.cart.getSnapshot().lines[0]!;
    act(() => demo.cart.setMethod(seven.id, "credits"));
    await clickWhenEnabled(() => screen.getByRole("button", { name: "Resume" }));
    // the confirmed MANA sale takes its line out of the cart, though the cart had it on Credits
    await waitFor(() => expect(demo.cart.getSnapshot().lines).toEqual([]), { timeout: 8000 });
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
  }, 20_000);

  it("web2: an unpriced resale line asks for a wallet only when it's a legacy order", () => {
    const resale = { ...createDemo({ session: "web2", lines: [{ offer: (s) => wearableResale(s), name: "Hat" }] }).cart.getSnapshot().lines[0]! };
    const trade = { ...resale, listing: { tradeId: "trade-1" } };
    // a trade's MANA goes through the relayed `accept`; a legacy order is the buyer's own wallet's executeOrder
    expect(lineRule(trade, { kind: "web2", account: BOOK.buyer }).guidance).toBeNull();
    expect(lineRule({ ...resale, listing: { orderId: "order-1" } }, { kind: "web2", account: BOOK.buyer }).guidance).toMatchObject({ nativeGasRequired: true });
  });

  it("web2: a resume that sends no MANA isn't held by the relay or the MANA balance", async () => {
    const session = { kind: "web2", account: BOOK.buyer } as const;
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    // the interrupted checkout's only group pays Credits; a MANA-only bundle outside it is held (relay off)
    const demo = createDemo({
      session: "web2",
      lines: [
        { offer: (s) => storeMint(s), name: "Hat", method: "credits" },
        { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle" },
      ],
      resolvers: { trade: async () => whole },
      checkout: (_lines, cart) => {
        const [hat] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: hat, offer: storeMint(session) }], session);
        return newCheckout(BOOK.buyer, part.groups, Date.now(), "interrupted");
      },
    });
    demo.services.gasless = false;
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(result.current.blocks.some((b) => b.kind === "manaHeld")).toBe(true));
    await waitFor(() => expect(result.current.canResume).toBe(true));
  });

  it("web2: a resume leaves room for MANA a sale in flight is about to spend", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    // the 2 MANA bundle is in flight (submitted) and the 2.3 MANA mint unfinished
    const seeded = (wei: bigint) => {
      const demo = createDemo({
        session: "web2",
        lines: [
          { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
          { offer: (s) => storeMint(s), name: "Hat", method: "mana" },
        ],
        resolvers: { trade: async () => whole },
        checkout: (_lines, cart) => {
          const [bundle, hat] = cart.getSnapshot().lines as [CartLine, CartLine];
          const part = partitionCart([{ line: bundle, offer: bundleOrder(session) }, { line: hat, offer: storeMint(session) }], session, { manaBalance: 10n ** 21n as never });
          const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "in flight");
          const b = state.groups.findIndex((g) => g.key.call.kind === "accept");
          state.groups[b] = { ...state.groups[b]!, status: "submitted", txHash: `0x${"aa".repeat(32)}`, attempts: 1 };
          return state;
        },
      });
      demo.services.wait = { timeoutMs: 60_000, pollMs: 60_000 };
      demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, wei);
      return demo;
    };
    // 4 MANA read, 2 of it about to go: the mint's 2.3 doesn't fit
    const tight = seeded(4n * 10n ** 18n);
    const a = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={tight}>{children}</DemoShell> });
    await waitFor(() => expect(a.result.current.manaBalance).toBe(4n * 10n ** 18n));
    await new Promise((r) => setTimeout(r, 300));
    expect(a.result.current.canResume).toBe(false);
    a.unmount();
    // 5 MANA leaves the 2.3 after the 2 in flight
    const room = seeded(5n * 10n ** 18n);
    const b = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={room}>{children}</DemoShell> });
    await waitFor(() => expect(b.result.current.manaBalance).toBe(5n * 10n ** 18n));
    await waitFor(() => expect(b.result.current.canResume).toBe(true));
  });

  it("a line confirmed in an earlier run isn't bought again after its method changes", async () => {
    const session = { kind: "web3", wallet: BOOK.buyer } as const;
    // mint 7 confirmed on MANA, mint 8 unfinished on Credits; then mint 7 is switched to Credits
    const demo = createDemo({
      session: "web3",
      lines: [
        { offer: (s) => storeMint(s, "wearable", 7n), name: "Hat 7", method: "mana" },
        { offer: (s) => storeMint(s, "wearable", 8n), name: "Hat 8", method: "credits" },
      ],
      checkout: (_lines, cart) => {
        const [seven, eight] = cart.getSnapshot().lines as [CartLine, CartLine];
        const part = partitionCart([{ line: seven, offer: storeMint(session, "wearable", 7n) }, { line: eight, offer: storeMint(session, "wearable", 8n) }], session);
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
        const m = state.groups.findIndex((g) => g.key.method === "mana");
        state.groups[m] = { ...state.groups[m]!, status: "confirmed", txHash: `0x${"ef".repeat(32)}`, attempts: 1 };
        return state;
      },
    });
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(result.current.partition).not.toBeNull());
    const seven = demo.cart.getSnapshot().lines.find((l) => l.display.name === "Hat 7")!;
    act(() => result.current.setMethod(seven.id, "credits"));
    await waitFor(() => expect(result.current.canConfirm).toBe(true));
    await act(async () => void (await result.current.confirm()));
    const auth = demo.shop.log.find((r) => r.name === "authorizeCreditBatch")!;
    expect((auth.body as { items: { itemId: string }[] }).items.map((i) => i.itemId)).toEqual(["8"]);
  });

  it("web2: MANA held on a line whose default is Credits leaves the Checkout fallback free for the top-up", async () => {
    renderCart({ session: "web2", balanceCents: 30, lines: [{ offer: (s) => storeMint(s), name: "Hat", method: "mana" }] }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 18n);
    });
    await screen.findByText(/doesn't cover the items paid in MANA/);
    await waitFor(() => expect(confirmButton()).toBeEnabled());
  });

  it("web2: a mixed cart already on its defaults with MANA held leaves no Checkout fallback that would do nothing", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    // a Credits-eligible mint and a MANA-only bundle, both on their defaults; 1 MANA, Credits enough for the mint
    renderCart({ session: "web2", lines: [{ offer: (s) => storeMint(s), name: "Hat" }, { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle" }], resolvers: { trade: async () => whole } }, (d) => {
      d.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 10n ** 18n);
    });
    await screen.findByText(/doesn't cover the items paid in MANA/);
    await waitFor(() => expect(confirmButton()).toBeDisabled());
  });

  it("web2 with the relay off: no MANA button and no Checkout fallback for a line only MANA pays", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    renderCart({ session: "web2", lines: [{ offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" }], resolvers: { trade: async () => whole } }, (d) => {
      HELD(d);
      d.services.gasless = false;
    });
    await screen.findByText(/Paying in MANA isn't available/);
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
    for (const id of ["pay-with-credits", "pay-with-credits-topup"]) {
      const button = screen.queryByTestId(id) as HTMLButtonElement | null;
      if (button) expect(button.disabled, id).toBe(true);
    }
  });

  it("web2 with a categorized bundle waits for its MANA read too", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    // the bundle's category reads as a wearable mint, which the line alone would put on Credits; its offer says MANA
    const demo = createDemo({ session: "web2", lines: [{ offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", category: "wearable" }], resolvers: { trade: async () => whole } });
    HELD(demo);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => (release = resolve));
    const call = demo.chain.call.bind(demo.chain);
    demo.chain.call = async (chainId, to, data) => {
      if (data.startsWith("0x70a08231")) await pending;
      return call(chainId, to, data);
    };
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(Object.keys(result.current.views ?? {})).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(result.current.review.kind).toBe("checking");
    expect(result.current.blockers.some((b) => /couldn't be read/.test(b))).toBe(false);
    release();
    await waitFor(() => expect(result.current.canConfirm).toBe(true));
  });

  it("web2 holding MANA: a Polygon bundle's MANA group can be confirmed, as an eligible mint's can", async () => {
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const checkoutOf = async (line: DemoLine) => {
      const demo = createDemo({ session: "web2", lines: [line], resolvers: { trade: async () => whole } });
      HELD(demo);
      const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
      await waitFor(() => expect(result.current.partition?.groups.some((g) => g.key.method === "mana")).toBe(true));
      await waitFor(() => expect(result.current.manaBalance).toBe(10n ** 21n));
      return { demo, result };
    };
    // MANA only, settling on Polygon: the in-app signer pays it through the relay, so no wallet is needed
    const bundle = await checkoutOf({ offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" });
    await waitFor(() => expect(bundle.result.current.walletNeededKeys).toEqual([]));
    await waitFor(() => expect(bundle.result.current.canConfirm).toBe(true));
    expect(bundle.demo.relay.posts).toHaveLength(0);
    expect(signedOrSent(bundle.demo)).toBe(0);
    const mint = await checkoutOf({ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" });
    await waitFor(() => expect(mint.result.current.walletNeededKeys).toEqual([]));
  });

  it("web2 with a saved MANA choice waits for its MANA read: the cart is checking, not refusing the line, then it pays", async () => {
    const demo = createDemo({ session: "web2", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" }] });
    HELD(demo);
    let release!: () => void;
    const held = new Promise<void>((resolve) => (release = resolve));
    const call = demo.chain.call.bind(demo.chain);
    // balanceOf(address): the MANA read, held until released
    demo.chain.call = async (chainId, to, data) => {
      if (data.startsWith("0x70a08231")) await held;
      return call(chainId, to, data);
    };
    const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    // the offers are back (the demo answers at once), the MANA read is not
    await waitFor(() => expect(Object.keys(result.current.views ?? {})).toHaveLength(1));
    await new Promise((resolve) => setTimeout(resolve, 100));
    expect(result.current.manaBalance).toBeNull();
    expect(result.current.review.kind).toBe("checking");
    // neither the line nor the summary asks to pay another way meanwhile, and nothing can be confirmed
    expect(result.current.refusedByLine).toEqual({});
    expect(result.current.blockers).not.toContain(METHOD_NOT_ALLOWED);
    expect(result.current.canConfirm).toBe(false);
    release();
    await waitFor(() => expect(result.current.manaBalance).toBe(10n ** 21n));
    await waitFor(() => expect(result.current.review.kind).toBe("current"));
    expect(result.current.partition!.refused).toEqual([]);
  });

  it("web2 with a saved MANA choice that holds none, or whose read fails, is asked to pay another way", async () => {
    const order: DemoLine = { offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" };
    const asked = async (demo: ReturnType<typeof createDemo>) => {
      const { result } = renderHook(() => useCheckout(), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
      await waitFor(() => expect(result.current.blockers).toContain(METHOD_NOT_ALLOWED));
      expect(Object.values(result.current.refusedByLine).map((r) => r.code)).toEqual(["methodNotAllowed"]);
    };
    // a zero balance (none set)
    await asked(createDemo({ session: "web2", lines: [order] }));
    // a read that fails
    const failing = createDemo({ session: "web2", lines: [order] });
    const call = failing.chain.call.bind(failing.chain);
    failing.chain.call = async (chainId, to, data) => {
      if (data.startsWith("0x70a08231")) throw new Error("rpc down");
      return call(chainId, to, data);
    };
    await asked(failing);
  });

  it("web2 with the deployment's relay off (no services override) is shown no MANA, a saved MANA choice included, and Credits stay", async () => {
    vi.stubEnv("VITE_SHOP_GASLESS", "false");
    onTestFinished(() => void vi.unstubAllEnvs());
    renderCart({ session: "web2", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order", method: "mana" }] }, (d) => {
      HELD(d);
      d.services.gasless = undefined;
    });
    const order = screen.getByRole("article", { name: "Order" });
    await waitFor(() => expect(within(order).getByRole("radio", { name: /Credits/ })).toBeTruthy());
    expect(within(order).queryByRole("radio", { name: /MANA/ })).toBeNull();
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
    expect(screen.queryByTestId("pay-with-mana-disabled")).toBeNull();
  });

  it("web2 with the relay off is shown no MANA, whatever it holds, and Credits still pay", async () => {
    renderCart({ session: "web2", lines: [{ offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" }] }, (d) => {
      HELD(d);
      d.services.gasless = false;
    });
    await waitFor(() => expect(screen.getByTestId("pay-with-credits")).toBeEnabled());
    expect(screen.queryByTestId("pay-with-mana")).toBeNull();
    expect(screen.queryByTestId("pay-with-mana-disabled")).toBeNull();
  });

  it("web2 with nothing to sign: the blocker asks to sign in again, never for a web3 wallet", async () => {
    renderCart({ session: "web2", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], noSigner: true });
    const blockers = await screen.findByRole("list", { name: "Why you can't confirm yet" });
    await waitFor(() => expect(blockers.textContent).toContain("Your sign-in can't confirm purchases right now. Sign in again to continue."));
    expect(blockers.textContent).not.toMatch(/wallet/i);
    expect(confirmButton()).toBeDisabled();
  });

  it("insufficient credits: upstream's checkout dialog with the shortfall, the cart's lines and the packs that close the gap", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat", quantity: 5 }], balanceCents: 30 });
    // As upstream: no inline shortfall; Checkout stays enabled and opens the dialog.
    await waitFor(() => expect(screen.getByTestId("pay-with-credits-topup")).toBeEnabled());
    expect(screen.queryByText(/57 Credits/)).toBeNull();
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    const dialog = await screen.findByRole("dialog", { name: "Buy Credits and Items" });
    expect(within(dialog).getByRole("heading", { name: "Buy Credits and Items" })).toBeTruthy();
    expect(within(dialog).getByTestId("cart-checkout-balance")).toHaveTextContent("My Credits Balance:3");
    expect(within(dialog).getByTestId("cart-checkout-insufficient")).toHaveTextContent("Insufficient Funds. You will need to buy 57 Credits to purchase these items.Learn More");
    // The line, its units and what they cost: 5 at 12 Credits.
    expect(within(within(dialog).getByTestId("dialog-lines")).getByText("Rainbow Hat").textContent).toBe("Rainbow Hat× 5");
    expect(within(dialog).getByTestId("dialog-lines")).toHaveTextContent("60");
    expect(within(dialog).getAllByTestId("credit-pack").map((b) => b.getAttribute("aria-label"))).toEqual([
      expect.stringContaining("100 Credits"),
      expect.stringContaining("260 Credits"),
      expect.stringContaining("540 Credits"),
    ]);
    expect(demo.cart.getSnapshot().lines[0]!.method).toBeNull();
    expect(dialog.textContent).not.toMatch(/MANA/);
    // Cancel closes it, and the cart is as it was.
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByTestId("cart-checkout")).toBeNull());
    expect(demo.cart.getSnapshot().lines).toHaveLength(1);
  });

  it("the top-up's way back is bound to the pack order it created: that order's grant returns to the cart, another's never", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat", quantity: 5 }], balanceCents: 30 });
    demo.services.openExternal = () => {};
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    const dialog = await screen.findByTestId("cart-checkout");
    await act(async () => fireEvent.click(within(dialog).getByTestId("cart-checkout-topup")));
    await waitFor(() => expect(demo.shop.log.some((r) => r.name === "createPackOrder")).toBe(true));
    const order = `order-${(demo.shop.log.find((r) => r.name === "createPackOrder")!.body as { packId: string }).packId}`;
    const raw = sessionStorage.getItem("dcl-shop-topup-return:v1");
    expect(takeTopUpReturn(Date.now(), "order-other")).toBeNull();
    sessionStorage.setItem("dcl-shop-topup-return:v1", raw!);
    expect(takeTopUpReturn(Date.now(), order)).toMatchObject({ path: "/shop/cart", orderId: order });
  });

  it("a pack checkout that does not start says so and drops the cart's hand-off, so no later top-up pays this basket", async () => {
    renderCart({
      session: "web3",
      lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat", quantity: 5 }],
      balanceCents: 30,
      handlers: { createPackOrder: () => ({ status: 500, body: { error: "down" } }) },
    });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    const dialog = await screen.findByTestId("cart-checkout");
    await act(async () => fireEvent.click(within(dialog).getByTestId("cart-checkout-topup")));
    expect(await within(dialog).findByRole("alert")).toBeTruthy();
    expect(sessionStorage.getItem(RESUME_CART_KEY)).toBeNull();
    expect(takeTopUpReturn()).toBeNull();
  });

  it("the packs dialog lists the lines the Credits pay: a LAND paid in MANA is not short of Credits", async () => {
    onTestFinished(marketplaceOn());
    renderCart({
      session: "web3",
      lines: [
        { offer: (s) => storeMint(s), name: "Rainbow Hat", quantity: 5 },
        { offer: (s) => parcelResale(s), listing: { orderId: "order-1" }, name: "Parcel 12,-4" },
      ],
      balanceCents: 30,
    });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    const dialog = await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 });
    const lines = within(dialog).getByTestId("dialog-lines");
    expect(lines).toHaveTextContent("Rainbow Hat");
    expect(lines).not.toHaveTextContent("Parcel 12,-4");
    expect(within(dialog).getByTestId("cart-checkout-insufficient")).toHaveTextContent("to purchase these items.");
  });

  it("in the app's web view, where Credits are not sold here, the dialog says where to get them", async () => {
    window.history.replaceState({}, "", "/?view=mobile-iap");
    resetIapModeCache();
    onTestFinished(() => {
      window.history.replaceState({}, "", "/");
      resetIapModeCache();
    });
    renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], balanceCents: 30 });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    const dialog = await screen.findByTestId("cart-checkout");
    expect(within(dialog).getByTestId("cart-checkout-insufficient")).toHaveTextContent("Get Credits in the Decentraland app, then come back to finish this purchase.");
    expect(within(dialog).queryByTestId("credit-pack")).toBeNull();
    expect(within(dialog).queryByRole("link", { name: "Learn More" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeTruthy();
  });

  it("a balance a few cents short says the whole Credits the buyer must add, rounded up", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], balanceCents: 115 });
    await clickWhenEnabled(() => screen.getByTestId("pay-with-credits-topup"));
    expect(await screen.findByTestId("cart-checkout-insufficient")).toHaveTextContent("You will need to buy 1 Credits to purchase this item.");
  });

  it("wallet rejection: the group fails as cancelled, nothing is bought, and the checkout can resume", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
    demo.wallet.next = "reject";
    await clickWhenEnabled(confirmButton);
    // Upstream's failure panel says why; closed, the cart's banner keeps the way to resume.
    const dialog = await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 });
    expect(within(dialog).getByTestId("buy-error")).toHaveTextContent("We couldn't complete your purchase this time. You cancelled the request in your wallet.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByTestId("cart-checkout")).toBeNull());
    expect(demo.cart.getSnapshot().lines).toHaveLength(1);
    expect(screen.getByText("A purchase from this cart didn't finish")).toBeTruthy();
    expect(demo.shop.log.some((r) => r.name === "cancelCreditAuthorizations")).toBe(true);
    await act(async () => fireEvent.click(screen.getByTestId("resume-checkout")));
    await screen.findByText("SUCCESS PAGE");
  });

  it("a revert (sold between review and settlement) fails the group without taking the line out", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], confirm: "reverted" });
    await clickWhenEnabled(confirmButton);
    expect(within(await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 })).getByTestId("buy-error")).toHaveTextContent(/The transaction failed on-chain/);
    expect(demo.cart.getSnapshot().lines).toHaveLength(1);
  });

  it("the failure panel's Try again runs again only what didn't complete", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
    demo.wallet.next = "reject";
    await clickWhenEnabled(confirmButton);
    const dialog = await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 });
    await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 });
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Try again" })));
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
  });

  it("Try again on a run that half completed sends only what failed: the item already bought is not bought twice", async () => {
    const { demo } = renderCart({
      session: "web3",
      lines: [
        { offer: (s) => storeMint(s), name: "Rainbow Hat" },
        { offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" },
      ],
    });
    // One signature declined: one group fails, the other completes.
    demo.wallet.next = "reject";
    await clickWhenEnabled(confirmButton);
    const dialog = await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 });
    await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 });
    const sentBefore = demo.relay.posts.length + demo.wallet.sent.length;
    expect(sentBefore).toBe(1);
    await act(async () => fireEvent.click(within(dialog).getByRole("button", { name: "Try again" })));
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
    // One more purchase sent, for the group that failed; the completed one was not sent again.
    expect(demo.relay.posts.length + demo.wallet.sent.length).toBe(sentBefore + 1);
  });

  it("a failure while something else holds the cart offers no Try again that would do nothing", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }] });
    demo.wallet.next = "reject";
    await clickWhenEnabled(confirmButton);
    const dialog = await screen.findByTestId("cart-checkout", undefined, { timeout: 5000 });
    await within(dialog).findByTestId("buy-error", undefined, { timeout: 5000 });
    // The wallet moves to another account: nothing can run again until that is sorted out.
    act(() => demo.wallet.emit("accountsChanged", [BOOK.reseller]));
    await waitFor(() => expect(within(screen.getByTestId("cart-checkout")).queryByRole("button", { name: "Try again" })).toBeNull());
    expect(within(screen.getByTestId("cart-checkout")).getByRole("button", { name: "Cancel" })).toBeTruthy();
  });

  it("closed, the cart's dialog gives focus back to the Checkout that opened it", async () => {
    renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat", quantity: 5 }], balanceCents: 30 });
    // Once the cart is first priced, the wallet's account and chain price it again (wallet.revision), and Checkout is
    // disabled until that check returns: waiting only for an enabled Checkout can press it disabled, and nothing opens.
    await walletSettled();
    await waitFor(() => expect(screen.getByTestId("pay-with-credits-topup")).toBeEnabled());
    const checkout = screen.getByTestId("pay-with-credits-topup");
    checkout.focus();
    fireEvent.click(checkout);
    const dialog = await screen.findByTestId("cart-checkout");
    expect(document.activeElement).toBe(dialog);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByTestId("cart-checkout")).toBeNull());
    expect(document.activeElement).toBe(screen.getByTestId("pay-with-credits-topup"));
  });

  it("while the purchase runs the dialog says so and cannot be closed; it goes when the purchase ends", async () => {
    let release = () => {};
    const gate = new Promise<void>((r) => (release = r));
    renderCart({
      session: "web3",
      lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }],
      // The Credits are reserved only once released: the purchase is held running until then.
      handlers: { authorizeCreditBatch: async ({ body }) => (await gate, batchAuthorization((body as { items: { usdPriceCents: number }[] }).items)) },
    });
    await clickWhenEnabled(confirmButton);
    const dialog = await screen.findByTestId("cart-checkout");
    expect(within(dialog).getByRole("heading", { name: "Buy Items" })).toBeTruthy();
    expect(dialog).toHaveTextContent("Preparing your purchase…");
    expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.getByTestId("cart-checkout")).toBeTruthy();
    await act(async () => release());
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
  });

  it("process death: a reloaded cart finds its pending group, watches it, and a late receipt completes it", async () => {
    const hash = `0x${"e".repeat(64)}`;
    let clock = 0;
    let gaveUp!: () => void;
    const watchGaveUp = new Promise<void>((resolve) => (gaveUp = resolve));
    const wait = {
      timeoutMs: 40,
      pollMs: 10,
      now: () => {
        if (clock >= 40) gaveUp();
        return clock;
      },
      sleep: async (ms: number) => {
        clock += ms;
      },
    };
    const { demo } = renderCart({
      session: "web3",
      lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }],
      checkout: (lines, cart) => {
        const offer = storeMint({ kind: "web3", wallet: BOOK.buyer });
        const part = partitionCart([{ line: cart.getSnapshot().lines[0]!, offer }], { kind: "web3", wallet: BOOK.buyer });
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "reloaded");
        state.groups[0] = { ...state.groups[0]!, status: "pending", txHash: hash, creditIds: ["0xabc"], attempts: 1 };
        void lines;
        return state;
      },
    }, (d) => {
      d.services.wait = wait;
    });
    expect(screen.getByText("A purchase from this cart is still being confirmed")).toBeTruthy();
    await act(() => watchGaveUp);
    expect(demo.cart.getSnapshot().checkout!.groups[0]!.status).toBe("pending");
    expect(screen.queryByRole("button", { name: "Start over" }), "a broadcast group can never be discarded").toBeNull();
    demo.chain.receipts.set(hash, "success");
    await act(async () => fireEvent.click(screen.getByTestId("resume-checkout")));
    await waitFor(() => expect(demo.cart.getSnapshot().lines).toHaveLength(0));
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("web2: CHECK AGAIN removes a confirmed sale's lines even when the sale no longer prices (its listing gone)", async () => {
    const hash = `0x${"f".repeat(64)}`;
    let clock = 0;
    let gaveUp!: () => void;
    const watchGaveUp = new Promise<void>((resolve) => (gaveUp = resolve));
    const wait = {
      timeoutMs: 40,
      pollMs: 10,
      now: () => {
        if (clock >= 40) gaveUp();
        return clock;
      },
      sleep: async (ms: number) => {
        clock += ms;
      },
    };
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    const { demo } = renderCart(
      {
        session: "web2",
        lines: [
          { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
          { offer: (s) => storeMint(s), name: "Hat", method: "credits" },
        ],
        resolvers: { trade: async () => whole },
        // the bundle's listing reads as gone now (its own sale took it), so its group no longer prices
        offers: "sold",
        // the bundle's MANA sale was relayed and isn't mined yet; the Credits mint is still to pay
        checkout: (_lines, cart) => {
          const [bundle, hat] = cart.getSnapshot().lines as [CartLine, CartLine];
          const part = partitionCart([{ line: bundle, offer: bundleOrder(session) }, { line: hat, offer: storeMint(session) }], session, { manaBalance: 10n ** 21n as never });
          const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
          const b = state.groups.findIndex((g) => g.key.call.kind === "accept");
          state.groups[b] = { ...state.groups[b]!, status: "pending", txHash: hash, attempts: 1 };
          return state;
        },
      },
      (d) => {
        d.services.wait = wait;
      },
    );
    await act(() => watchGaveUp);
    demo.chain.receipts.set(hash, "success");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Check again" })));
    // the bundle is bought: out of the cart, so nothing can buy it again; the mint stays to pay
    await waitFor(() => expect(demo.cart.getSnapshot().lines.map((l) => l.display.name)).toEqual(["Hat"]));
  });

  it("web2: RESUME removes the lines of a sale it watched to confirmation, though that sale no longer prices", async () => {
    const hash = `0x${"d".repeat(64)}`;
    let clock = 0;
    let gaveUp!: () => void;
    const watchGaveUp = new Promise<void>((resolve) => (gaveUp = resolve));
    const wait = {
      timeoutMs: 40,
      pollMs: 10,
      now: () => {
        if (clock >= 40) gaveUp();
        return clock;
      },
      sleep: async (ms: number) => {
        clock += ms;
      },
    };
    const own = creatorTrade().sent[0]!;
    const whole = creatorTrade({ id: "trade-bundle-1", sent: [own, { ...own, itemId: "8" }] });
    const session = { kind: "web2", account: BOOK.buyer } as const;
    const { demo } = renderCart(
      {
        session: "web2",
        lines: [
          { offer: (s) => bundleOrder(s), listing: { tradeId: "trade-bundle-1" }, name: "Bundle", method: "mana" },
          { offer: (s) => storeMint(s), name: "Hat", method: "credits" },
        ],
        resolvers: { trade: async () => whole },
        // the bundle's listing reads as gone now (its own sale took it), so its group no longer prices
        offers: "sold",
        // the bundle's MANA sale was relayed and isn't mined yet; the Credits mint is still to pay
        checkout: (_lines, cart) => {
          const [bundle, hat] = cart.getSnapshot().lines as [CartLine, CartLine];
          const part = partitionCart([{ line: bundle, offer: bundleOrder(session) }, { line: hat, offer: storeMint(session) }], session, { manaBalance: 10n ** 21n as never });
          const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
          const b = state.groups.findIndex((g) => g.key.call.kind === "accept");
          state.groups[b] = { ...state.groups[b]!, status: "pending", txHash: hash, attempts: 1 };
          return state;
        },
      },
      (d) => {
        d.services.wait = wait;
      },
    );
    await act(() => watchGaveUp);
    demo.chain.receipts.set(hash, "success");
    // the resume watches the bundle's sale to its end
    await clickWhenEnabled(() => screen.getByTestId("resume-checkout"));
    await waitFor(() => expect(demo.cart.getSnapshot().checkout?.groups.find((g) => g.key.call.kind === "accept")?.status).toBe("confirmed"), { timeout: 8000 });
    // the watched bundle's line goes, so nothing can buy it again once the checkout ends; the mint stays
    await waitFor(() => expect(demo.cart.getSnapshot().lines.map((l) => l.display.name)).toEqual(["Hat"]), { timeout: 8000 });
  }, 20_000);

  it("a sale the cart's watcher sees confirmed, with nothing running, ends the checkout with its receipt", async () => {
    const hash = `0x${"c".repeat(64)}`;
    const session = { kind: "web3", wallet: BOOK.buyer } as const;
    const demo = createDemo({
      session: "web3",
      lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }],
      checkout: (_lines, cart) => {
        const [hat] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: hat, offer: storeMint(session) }], session);
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
        state.groups[0] = { ...state.groups[0]!, status: "pending", txHash: hash, attempts: 1 };
        return state;
      },
    });
    // mined while the page was away: the watcher started on load confirms it
    demo.chain.receipts.set(hash, "success");
    const onComplete = vi.fn();
    renderHook(() => useCheckout({ onComplete }), { wrapper: ({ children }) => <DemoShell demo={demo}>{children}</DemoShell> });
    await waitFor(() => expect(onComplete).toHaveBeenCalledTimes(1));
    const [purchased, , groups] = onComplete.mock.calls[0]!;
    expect(purchased.map((p: { name: string }) => p.name)).toEqual(["Rainbow Hat"]);
    expect(groups.map((g: { key: { call: { kind: string } } }) => g.key.call.kind)).toEqual(["storeBuy"]);
    expect(demo.cart.getSnapshot().lines).toEqual([]);
    expect(demo.cart.getSnapshot().checkout).toBeNull();
  });

  describe("a checkout with one group confirmed and another failed, the confirmed lines still in the cart", () => {
    const session = { kind: "web3", wallet: BOOK.buyer } as const;
    const scenario = (): DemoScenario => ({
      session: "web3",
      lines: [
        { offer: (s) => storeMint(s), name: "Rainbow Hat" },
        { offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" },
      ],
      // the order's MANA sale confirmed; the hat's Credits failed before anything went out; a reload between the
      // order's confirmation and the end of the run kept the order's line in the cart
      checkout: (_lines, cart) => {
        const [hat, order] = cart.getSnapshot().lines as [CartLine, CartLine];
        const part = partitionCart([{ line: hat, offer: storeMint(session) }, { line: order, offer: creatorOrder(session) }], session);
        const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
        const a = state.groups.findIndex((g) => g.key.call.kind === "accept");
        const b = state.groups.findIndex((g) => g.key.call.kind === "storeBuy");
        state.groups[a] = { ...state.groups[a]!, status: "confirmed", txHash: `0x${"a".repeat(64)}`, attempts: 1 };
        state.groups[b] = { ...state.groups[b]!, status: "failed", failure: { kind: "rejected", message: "declined" } as never, attempts: 1 };
        return state;
      },
    });
    const names = (demo: { cart: { getSnapshot(): { lines: CartLine[] } } }) => demo.cart.getSnapshot().lines.map((l) => l.display.name);

    it("buying the rest ends the checkout with the confirmed group's lines gone and receipted, never bought again", async () => {
      const { demo } = renderCart(scenario());
      await clickWhenEnabled(confirmButton);
      await waitFor(() => expect(demo.cart.getSnapshot().checkout).toBeNull(), { timeout: 8000 });
      expect(names(demo)).toEqual([]);
      // the order was not sent again: only the hat's Credits ran
      expect(demo.relay.posts.filter((p) => JSON.stringify(p).toLowerCase().includes("accept"))).toHaveLength(0);
      // the receipt names both: the order confirmed in the earlier run, and the hat bought now
      expect(loadReceipt()?.items.map((i) => i.name).sort()).toEqual(["Order", "Rainbow Hat"]);
    }, 20_000);

    it("Start over takes the confirmed group's lines out with the record, so they can't be bought again", async () => {
      const { demo } = renderCart(scenario());
      await clickWhenEnabled(() => screen.getByRole("button", { name: "Start over" }));
      await waitFor(() => expect(demo.cart.getSnapshot().checkout).toBeNull());
      expect(names(demo)).toEqual(["Rainbow Hat"]);
    });
  });

  it("CHECK AGAIN only checks: a payment held behind one in flight starts on the buyer's own Resume, not on the check", async () => {
    const hash = `0x${"e".repeat(64)}`;
    let clock = 0;
    let gaveUp!: () => void;
    const watchGaveUp = new Promise<void>((resolve) => (gaveUp = resolve));
    const wait = {
      timeoutMs: 40,
      pollMs: 10,
      now: () => {
        if (clock >= 40) gaveUp();
        return clock;
      },
      sleep: async (ms: number) => {
        clock += ms;
      },
    };
    const session = { kind: "web3" as const, wallet: BOOK.buyer };
    const { demo } = renderCart(
      {
        session: "web3",
        lines: [
          { offer: (s) => storeMint(s), name: "Rainbow Hat" },
          { offer: (s) => creatorOrder(s), listing: { tradeId: "trade-creator-1" }, name: "Order" },
        ],
        // A (the store's mint) was relayed and isn't mined yet; B (the creator's order) waited on it.
        checkout: (_lines, cart) => {
          const [hat, order] = cart.getSnapshot().lines as [CartLine, CartLine];
          const part = partitionCart([{ line: hat, offer: storeMint(session) }, { line: order, offer: creatorOrder(session) }], session);
          const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
          const a = state.groups.findIndex((g) => g.key.call.kind === "storeBuy");
          state.groups[a] = { ...state.groups[a]!, status: "pending", txHash: hash, creditIds: ["0xabc"], attempts: 1 };
          return state;
        },
      },
      (d) => {
        d.services.wait = wait;
      },
    );
    const statusOf = (call: string) => demo.cart.getSnapshot().checkout!.groups.find((g) => g.key.call.kind === call)!.status;
    expect(screen.getByText("A purchase from this cart is still being confirmed")).toBeTruthy();
    await act(() => watchGaveUp);
    expect(statusOf("storeBuy")).toBe("pending");
    // A's receipt lands just before the buyer checks again.
    demo.chain.receipts.set(hash, "success");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Check again" })));
    await waitFor(() => expect(statusOf("storeBuy")).toBe("confirmed"));
    await act(async () => {});
    // The check confirmed A and started nothing: B is still idle, with no credit and no signature for it.
    expect(statusOf("accept")).toBe("idle");
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
    // B starts from the buyer's own Resume.
    await clickWhenEnabled(() => screen.getByRole("button", { name: "Resume" }));
    await waitFor(() => expect(demo.shop.log.filter((r) => r.name === "authorizeCreditBatch")).toHaveLength(1), { timeout: 5000 });
  });

  function seeded(status: "failed" | "authorizing", creditIds: string[] = []): DemoScenario["checkout"] {
    return (_lines, cart) => {
      const offer = storeMint({ kind: "web3", wallet: BOOK.buyer });
      const part = partitionCart([{ line: cart.getSnapshot().lines[0]!, offer }], { kind: "web3", wallet: BOOK.buyer });
      const state = newCheckout(BOOK.buyer, part.groups, Date.now(), "earlier");
      state.groups[0] = {
        ...state.groups[0]!,
        status,
        creditIds,
        attempts: 1,
        failure: status === "failed" ? { kind: "rejected", message: "You cancelled the request in your wallet." } : null,
      };
      return state;
    };
  }

  it("resume runs no group at a price the buyer has not accepted", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], offers: "repriced", checkout: seeded("failed") });
    await screen.findByText("Something changed since you added it");
    expect(screen.getByTestId("resume-checkout")).toBeDisabled();
    await act(async () => fireEvent.click(screen.getByTestId("resume-checkout")));
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
    fireEvent.click(await screen.findByRole("button", { name: "Accept the changes" }));
    await clickWhenEnabled(() => screen.getByTestId("resume-checkout"));
    await screen.findByText("SUCCESS PAGE", {}, { timeout: 5000 });
    const auth = demo.shop.log.find((r) => r.name === "authorizeCreditBatch")!;
    expect((auth.body as { items: { usdPriceCents: number }[] }).items[0]!.usdPriceCents).toBe(135);
  });

  it("resume is refused while the wallet is on another account than the signed session", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], walletAccount: BOOK.reseller, checkout: seeded("failed") });
    await screen.findByText("Your wallet switched accounts");
    expect(screen.getByTestId("resume-checkout")).toBeDisabled();
    await act(async () => fireEvent.click(screen.getByTestId("resume-checkout")));
    expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
    expect(demo.relay.posts).toHaveLength(0);
  });

  it("confirming over a group left authorizing cancels its reserved credit before authorizing a new one", async () => {
    const { demo } = renderCart({ session: "web3", lines: [{ offer: (s) => storeMint(s), name: "Rainbow Hat" }], checkout: seeded("authorizing", ["0xold"]) });
    await clickWhenEnabled(confirmButton);
    await screen.findByText("SUCCESS PAGE", {}, { timeout: 5000 });
    const names = demo.shop.log.map((r) => r.name);
    const cancel = demo.shop.log.find((r) => r.name === "cancelCreditAuthorizations");
    expect((cancel?.body as { salts: string[] } | undefined)?.salts).toEqual(["0xold"]);
    expect(names.indexOf("cancelCreditAuthorizations")).toBeLessThan(names.indexOf("authorizeCreditBatch"));
  });

  it("account change mid-flow: a wallet on another account blocks confirming until it is resolved", async () => {
    renderCart({ session: "web3", lines: MIXED, walletAccount: BOOK.reseller });
    await screen.findByText("Your wallet switched accounts");
    expect(confirmButton()).toBeDisabled();
  });

  it("LAND in a web3 cart is MANA only on Ethereum, in its own group", async () => {
    onTestFinished(marketplaceOn());
    renderCart({ session: "web3", lines: [{ offer: (s) => parcelResale(s), listing: { orderId: "order-1" }, name: "Parcel 12,-4" }] });
    expect(screen.getByTestId("payment-mana-only").textContent).toContain("Paid in MANA on Ethereum");
    expect(screen.getByTestId("payment-mana-only").textContent).toContain("LAND, estates and rentals are sold in MANA.");
    expect(screen.getByTestId("total-mana-1").textContent).toMatch(/4,000\s*MANA/);
    expect(screen.queryByTestId("total-credits")).toBeNull();
    await walletSettled();
  });
});

describe("an email account's cart, signed through its in-app wallet only against what the buyer confirmed", () => {
  // The in-app wallet signs through its bound entry, which refuses any purchase call the confirmed lines don't hold. So a
  // purchase that completes here was held to the intent Confirm or Resume built, and one built from the wrong groups,
  // or none, would sign nothing.
  const bind = (d: ReturnType<typeof createDemo>) => {
    const signBound = vi.fn(async () => `0x${"11".repeat(64)}1b`);
    registerBoundSigner(d.wallet, signBound);
    return signBound;
  };
  const purchaseSignedByWallet = (d: ReturnType<typeof createDemo>) => d.wallet.requests.some((r) => r.method === "eth_signTypedData_v4");

  it("Confirm: the cart's lines, signed through the bound entry", async () => {
    let signBound = vi.fn();
    const { demo } = renderCart({ session: "web2", lines: [MIXED![0]!] }, (d) => (signBound = bind(d)));
    await clickWhenEnabled(confirmButton);
    await screen.findByText("SUCCESS PAGE", undefined, { timeout: 5000 });
    expect(signBound).toHaveBeenCalledTimes(1);
    expect(purchaseSignedByWallet(demo)).toBe(false);
    expect(demo.relay.posts).toHaveLength(1);
  });

  for (const session of ["web3", "web2"] as const) {
    it(`a mint re-priced since the review, paid with Credits, stops at settlement before any wallet is asked (${session})`, async () => {
      // The store asks 2.4 MANA for the Hat its Credits offer was quoted at 2.3 MANA for.
      const store = vi.fn(async () => ({ priceWei: (2_400n * 10n ** 15n).toString(), available: 10 }));
      let signBound = vi.fn();
      const { demo } = renderCart({ session, lines: [MIXED![0]!], resolvers: { store } }, (d) => {
        if (session === "web2") signBound = bind(d);
      });
      await clickWhenEnabled(confirmButton);
      await waitFor(() => expect(store).toHaveBeenCalled());
      await waitFor(() => expect(confirmButton()).toBeEnabled());
      expect(demo.shop.log.some((r) => r.name === "authorizeCreditBatch")).toBe(false);
      expect(signBound).not.toHaveBeenCalled();
      expect(purchaseSignedByWallet(demo)).toBe(false);
      expect(demo.relay.posts).toHaveLength(0);
    });
  }

  it("Resume: the interrupted checkout's own groups, which a fresh confirmation could not pay", async () => {
    const session = { kind: "web2", account: BOOK.buyer } as const;
    const demo = createDemo({
      session: "web2",
      lines: [
        { offer: (s) => storeMint(s, "wearable", 7n), name: "Hat 7", method: "mana" },
        { offer: (s) => storeMint(s, "wearable", 8n), name: "Hat 8", method: "mana" },
      ],
      checkout: (_lines, cart) => {
        const [seven] = cart.getSnapshot().lines as [CartLine];
        const part = partitionCart([{ line: seven, offer: storeMint(session, "wearable", 7n) }], session, { manaBalance: 10n ** 21n as never });
        return newCheckout(BOOK.buyer, part.groups, Date.now(), "interrupted");
      },
    });
    // 2.3 MANA covers mint 7 alone: the cart's two mints can't be confirmed, and the interrupted one can be resumed.
    demo.chain.manaBalances.set(`137:${BOOK.buyer.toLowerCase()}`, 23n * 10n ** 17n);
    const signBound = bind(demo);
    render(<DemoShell demo={demo}><CartPage /></DemoShell>);
    await clickWhenEnabled(() => screen.getByRole("button", { name: "Resume" }));
    const approve = await screen.findByTestId("authorize-step-action", undefined, { timeout: 5000 }).catch(() => null);
    if (approve) await act(async () => fireEvent.click(approve));
    await waitFor(() => expect(demo.cart.getSnapshot().lines.map((l) => l.display.name)).toEqual(["Hat 8"]), { timeout: 8000 });
    expect(signBound).toHaveBeenCalledTimes(1);
  }, 20_000);
});
