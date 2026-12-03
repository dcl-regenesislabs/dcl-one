// @vitest-environment jsdom
import "../test-setup";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { Hex } from "viem";
import { useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import nameBuyStyles from "@dcl/one-ui/apps/shop/ShopNameBuyModal.module.css";
import { setSplitPaymentForTests } from "@shop/payment/present";

import { LAND_NETWORKS } from "@shop/land/contracts";
import { erc20Abi } from "@dcl/one-ui/apps/shop/land/evm";
import { NET, nameResult } from "../land/fixtures";
import { fakeWallet, stubClient, type Answer } from "../land/testkit";
import type { ShopSigner } from "@shop/api/signer";
import { ShopHarness, type SessionKind } from "../land/testkit-react";
import { marketplaceOn } from "../market/testing-flags";
import { CHAIN } from "@shop/model/chain";
import { controllerAbi, NAME_PRICE_WEI, registrarAbi, useCreditsAbi } from "./names";
import NamesHub from "./NamesHub";
import { interimNameOffer } from "./offer";
import { RESUME_NAME_KEY } from "./resume";
import type { EvmAddress } from "@shop/model/address";
import type { PurchaseOffer } from "@shop/model/purchase";
import { nameRegistration } from "@shop/payment/fixtures";
import { isIapMode, resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";

const MANA = 10n ** 18n;
const BUYER = "0x0000000000000000000000000000000000000b0b";
const MAINNET = LAND_NETWORKS[CHAIN.ETHEREUM]!;
const timing = { wait: { pollMs: 0, timeoutMs: 50 }, acrossPoll: { intervalMs: 0, maxAttempts: 1, fetchImpl: async () => new Response(JSON.stringify({ status: "filled", actionsSucceeded: true, fillTx: "0xfill" })) } };

type Setup = {
  session: SessionKind;
  available?: boolean;
  creditsQuote?: string | null;
  balanceCents?: number;
  ethMana?: bigint;
  polygonMana?: bigint;
  chainId?: number;
  extra?: Record<string, Answer>;
  host?: Record<string, unknown>;
  path?: string;
  /** The Shop client's request signer, in place of the stub's (one that waits, to hold a request while it is signed). */
  sign?: ShopSigner["sign"];
};

/** Where the page left the URL. */
const Where = () => {
  const { pathname, search } = useLocation();
  return <output data-testid="location">{pathname + search}</output>;
};

function setup(o: Setup) {
  const wallet = fakeWallet({
    account: BUYER,
    chainId: o.chainId ?? 1,
    reads: [
      { abi: registrarAbi, name: "available", answer: () => o.available ?? true },
      { abi: registrarAbi, name: "ownerOf", answer: () => BUYER },
      { abi: erc20Abi, name: "balanceOf", answer: (_args, to) => (to === MAINNET.mana ? (o.ethMana ?? 500n * MANA) : (o.polygonMana ?? 0n)) },
      { abi: erc20Abi, name: "allowance", answer: () => 0n },
      { abi: controllerAbi, name: "PRICE", answer: () => NAME_PRICE_WEI },
      { abi: controllerAbi, name: "acceptedToken", answer: () => MAINNET.mana },
      { abi: controllerAbi, name: "registrar", answer: () => MAINNET.nameRegistrar },
    ],
    writes: [controllerAbi, useCreditsAbi],
  });
  const reader = (chainId: number) => ({ chainId, call: (to: string, data: Hex) => wallet.request({ method: "eth_call", params: [{ to, data }] }) as Promise<Hex> });
  const client = stubClient({
    "POST /shop-api/v1/credit-quotes": { body: { items: [], amounts: [o.creditsQuote === undefined ? "500" : o.creditsQuote] } },
    "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": { body: { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: o.balanceCents ?? 10_000, credits: (o.balanceCents ?? 10_000) / 10 } } },
    "GET /shop-api/v1/packs": { body: { packs: [{ id: "p1", usd: 10, credits: 100, recommended: false, order: 1 }, { id: "p2", usd: 50, credits: 500, recommended: true, order: 2 }] } },
    ...o.extra,
  }, o.sign ? { sign: o.sign } : {});
  const offerSource = interimNameOffer({ client, reader: reader(1), chainId: 1 });
  const view = render(
    <ShopHarness session={o.session} account={BUYER} provider={o.session === "web3" ? wallet : null} path={o.path ?? "/shop/names"} route="/shop/names" host={o.host}>
      <>
        <NamesHub client={client} offerSource={offerSource} loadBanned={async () => ["banned"]} debounceMs={0} modal={{ readerFor: reader, timing }} />
        <Where />
      </>
    </ShopHarness>,
  );
  return { wallet, client, view };
}

const type = (value: string) => fireEvent.change(screen.getByRole("textbox", { name: "Search for a NAME" }), { target: { value } });

beforeEach(() => sessionStorage.clear());
afterEach(() => vi.restoreAllMocks());


// The split (Credits and MANA together) follows its rollout (`dapps-shop-credits-mana-split`), off unless a render says
// on: these tests cover it as it runs once it is offered.
let undoSplit: () => void = () => {};
beforeEach(() => {
  undoSplit = setSplitPaymentForTests(true);
});
afterEach(() => undoSplit());

describe("NAME registration search", () => {
  it("sanitizes input and explains invalid, banned and taken NAMEs; a taken one points to the resale browse", async () => {
    setup({ session: "web2" });
    type("a");
    expect(await screen.findByText("NAME too short: NAMEs must be at least 2 characters long.")).toBeInTheDocument();
    type("banned");
    expect(await screen.findByText("This NAME is not available.")).toBeInTheDocument();
    type("Na cho!");
    expect(screen.getByRole("textbox", { name: "Search for a NAME" })).toHaveValue("Nacho");
  });

  it("links a taken NAME to its resale search, for a web3 session with the Marketplace on", async () => {
    onTestFinished(marketplaceOn());
    setup({ session: "web3", available: false });
    type("taken");
    expect(await screen.findByRole("link", { name: "Make offer" })).toHaveAttribute("href", "/shop/names?section=resale&search=taken");
    expect(screen.getByRole("button", { name: "Claim name" })).toBeDisabled();
  });

  it("without the Marketplace (a web2 session), a taken NAME only asks for another: an offer is a Marketplace bid", async () => {
    onTestFinished(marketplaceOn());
    setup({ session: "web2", available: false });
    type("taken");
    expect(await screen.findByText("This NAME is taken. Choose another NAME.")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Make offer" })).toBeNull();
  });

  it("prices an available NAME in credits for everyone", async () => {
    setup({ session: "web2" });
    type("Nacho");
    expect(await screen.findByText("Nacho is available!")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Claim name for 500 Credits" })).toBeEnabled();
    expect(screen.queryByText(/MANA from your wallet/)).toBeNull();
  });

  it("an offer the rule judges a resale is a taken NAME: no credit price, no credits wording, a link to the resale browse", async () => {
    onTestFinished(marketplaceOn());
    const resale: PurchaseOffer = { ...nameRegistration({ kind: "web3", wallet: BUYER as EvmAddress }), sale: "secondary" };
    vi.spyOn(console, "warn").mockImplementation(() => {});
    render(
      <ShopHarness session="web3" account={BUYER} provider={null} path="/shop/names" route="/shop/names">
        <NamesHub offerSource={async () => resale} loadBanned={async () => []} debounceMs={0} />
      </ShopHarness>,
    );
    type("Nacho");
    expect(await screen.findByRole("link", { name: "Make offer" })).toHaveAttribute("href", "/shop/names?section=resale&search=Nacho");
    expect(screen.getByRole("button", { name: "Claim name" })).toBeDisabled();
    expect(screen.queryByText(/Credits/)).toBeNull();
  });

  it("sends a signed-out visitor to sign in", async () => {
    const onSignIn = vi.fn();
    setup({ session: "signedOut", host: { onSignIn } });
    type("Nacho");
    fireEvent.click(await screen.findByRole("button", { name: "Claim name for 500 Credits" }));
    expect(onSignIn).toHaveBeenCalled();
  });

  it("opens the buy dialog on the NAME a link names, as the in-world Shop's CLAIM NAME sends it", async () => {
    setup({ session: "web2", path: "/shop/names?name=Nacho" });
    expect(await screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Search for a NAME" })).toHaveValue("Nacho");
  });

  it("keeps the link's other parameters, and takes its NAME over a stashed top-up's", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Stashed");
    setup({ session: "web2", path: "/shop/names?name=Nacho&utm_source=bevy-web-client" });
    expect(await screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" })).toBeInTheDocument();
    expect(screen.getByTestId("location")).toHaveTextContent("/shop/names?utm_source=bevy-web-client");
    // The superseded top-up NAME is taken too: it would reopen on a later visit.
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
  });

  it("ignores a linked NAME that can't be registered", async () => {
    setup({ session: "web2", path: "/shop/names?name=no%20way" });
    await screen.findByRole("textbox", { name: "Search for a NAME" });
    expect(screen.getByRole("textbox", { name: "Search for a NAME" })).toHaveValue("");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("re-opens the buy dialog on the NAME a top-up was started for", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    setup({ session: "web2" });
    expect(await screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" })).toBeInTheDocument();
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
  });
});

describe("the NAME buy dialog", () => {
  const open = async () => {
    type("Nacho");
    await screen.findByText("Nacho is available!");
    fireEvent.click(screen.getByRole("button", { name: /^Claim/ }));
    return screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" });
  };

  it("gives a web3 wallet credits first and selected, MANA second", async () => {
    setup({ session: "web3" });
    const dialog = await open();
    const radios = await within(dialog).findAllByRole("radio");
    expect(radios.map((r) => r.closest("label")!.textContent)).toEqual([expect.stringContaining("Credits"), expect.stringContaining("MANA on Ethereum")]);
    expect(radios[0]).toBeChecked();
  });

  it("Escape returns focus to Claim without sending a NAME purchase", async () => {
    const { wallet } = setup({ session: "web3" });
    type("Nacho");
    await screen.findByText("Nacho is available!");
    const claim = screen.getByRole("button", { name: /^Claim/ });
    claim.focus();
    fireEvent.click(claim);
    const dialog = await screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" });
    expect(dialog.tagName).toBe("DIALOG");
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(dialog).not.toBeInTheDocument();
    expect(claim).toHaveFocus();
    expect(wallet.sent).toHaveLength(0);
  });

  it("offers a web2 account credits only, straight to the confirmation", async () => {
    setup({ session: "web2" });
    const dialog = await open();
    expect(within(dialog).queryByRole("radio")).toBeNull();
    expect(within(dialog).getByRole("textbox", { name: "Re-enter the NAME" })).toBeInTheDocument();
    expect(dialog.textContent).not.toMatch(/MANA/);
  });

  it("short on credits is an explicit top-up and keeps credits selected, never moving to MANA", async () => {
    setup({ session: "web3", balanceCents: 1_000 });
    const dialog = await open();
    await within(dialog).findByText("Insufficient Credits.", { exact: false });
    expect(within(dialog).getAllByRole("radio")[0]).toBeChecked();
    expect(within(dialog).getByText(/You need/)).toHaveTextContent("You need 400 more Credits to purchase this NAME.");
    expect(within(await within(dialog).findByRole("group", { name: "Buy Credits" })).getByRole("radio", { name: /500 Credits/ })).toBeChecked();
    expect(within(dialog).getByRole("button", { name: "Continue" })).toBeDisabled();
  });

  it("places the shortfall message, pack grid and checkout button in the same panel", async () => {
    setup({ session: "web3", balanceCents: 0 });
    const dialog = await open();
    const grid = await within(dialog).findByRole("group", { name: "Buy Credits" });
    const panel = within(dialog).getByRole("status");
    expect(panel.classList).toContain(nameBuyStyles.topUp);
    expect(grid.classList).toContain(nameBuyStyles.packs);
    expect(within(panel).getByText("Insufficient Credits.").classList).toContain(nameBuyStyles.shortfall);
    expect(grid.nextElementSibling).toBe(within(panel).getByRole("button", { name: "Buy Credits" }));
  });

  it("lets the buyer change the pack with the keyboard and keeps Credits selected", async () => {
    const user = userEvent.setup();
    setup({ session: "web3", balanceCents: 0 });
    const dialog = await open();
    const packs = within(await within(dialog).findByRole("group", { name: "Buy Credits" }));
    const recommended = await packs.findByRole("radio", { name: /500 Credits/ });
    recommended.focus();
    await user.keyboard("{ArrowLeft}");
    expect(packs.getByRole("radio", { name: /100 Credits/ })).toBeChecked();
    expect(within(within(dialog).getByRole("group", { name: "Pay with" })).getByRole("radio", { name: /^Credits/ })).toBeChecked();
  });

  it("starts a pack checkout for the shortfall and stashes the NAME to resume", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } } } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://checkout.stripe.test/o1"));
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBe("Nacho");
    vi.unstubAllGlobals();
  });

  it("a top-up whose checkout redirect throws keeps no NAME to resume: no checkout opened", async () => {
    const assign = vi.fn(() => {
      throw new TypeError("Invalid URL");
    });
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://[" } } } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    expect(await within(dialog).findByText(/We couldn't start the Credits checkout/)).toBeInTheDocument();
    expect(assign).toHaveBeenCalledWith("https://[");
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
    vi.unstubAllGlobals();
  });

  it("a top-up whose NAME could not be saved and whose redirect throws leaves another checkout's NAME alone", async () => {
    const assign = vi.fn(() => {
      throw new TypeError("Invalid URL");
    });
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://[" } } } });
    const dialog = await open();
    const button = await within(dialog).findByRole("button", { name: "Buy Credits" });
    // Another checkout saved its NAME, and the storage is now full: this attempt's write fails.
    sessionStorage.setItem(RESUME_NAME_KEY, "Mira");
    const setItem = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key === RESUME_NAME_KEY) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    fireEvent.click(button);
    expect(await within(dialog).findByText(/We couldn't start the Credits checkout/)).toBeInTheDocument();
    expect(assign).toHaveBeenCalledWith("https://[");
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBe("Mira");
    vi.unstubAllGlobals();
  });

  it("a top-up whose dialog goes while its order is signed sends no order and opens no checkout", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    let signing = () => {};
    const started = new Promise<void>((r) => (signing = r));
    const sign: ShopSigner["sign"] = async (_method, path) => {
      if (path.endsWith("/pack-orders")) {
        signing();
        await held;
      }
      return { "x-identity-auth-chain-0": "stub" };
    };
    const { client, view } = setup({ session: "web2", balanceCents: 1_000, sign, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } } } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await started;
    view.unmount();
    release();
    await new Promise((r) => setTimeout(r, 20));
    expect(client.requests.filter((r) => r.url.endsWith("/pack-orders"))).toHaveLength(0);
    expect(assign).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });

  it("a top-up whose dialog goes after its order was sent opens no checkout for the late answer", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    let answer = () => {};
    const answered = new Promise<void>((r) => (answer = r));
    let sending = () => {};
    const sent = new Promise<void>((r) => (sending = r));
    const order: Answer = async () => {
      sending();
      await answered;
      return { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } };
    };
    const { client, view } = setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": order } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await sent;
    view.unmount();
    answer();
    await new Promise((r) => setTimeout(r, 20));
    expect(client.requests.filter((r) => r.url.endsWith("/pack-orders"))).toHaveLength(1);
    expect(assign).not.toHaveBeenCalled();
    vi.unstubAllGlobals();
  });

  it("a dismissed top-up's late answer leaves the NAME to resume alone: it may be a newer dialog's", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    let answer = () => {};
    const answered = new Promise<void>((r) => (answer = r));
    let sending = () => {};
    const sent = new Promise<void>((r) => (sending = r));
    const order: Answer = async () => {
      sending();
      await answered;
      return { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } };
    };
    const { view } = setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": order } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await sent;
    view.unmount();
    // Meanwhile a newer dialog saved its own NAME for its checkout.
    sessionStorage.setItem(RESUME_NAME_KEY, "Mira");
    answer();
    await new Promise((r) => setTimeout(r, 20));
    expect(assign).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBe("Mira");
    vi.unstubAllGlobals();
  });

  it("in the iOS app's web view states the shortfall but sells no pack", async () => {
    resetIapModeCache();
    onTestFinished(() => {
      window.history.replaceState({}, "", "/");
      resetIapModeCache();
    });
    window.history.replaceState({}, "", "/shop?view=mobile-iap");
    expect(isIapMode()).toBe(true);
    window.history.pushState({}, "", "/shop/names");
    setup({ session: "web2", balanceCents: 1_000 });
    const dialog = await open();
    expect(await within(dialog).findByText(/You need/)).toHaveTextContent("You need 400 more Credits");
    expect(within(dialog).queryByRole("button", { name: "Buy Credits" })).toBeNull();
  });

  it("keeps an unavailable credits price as the main action, with the reason; MANA stays a choice for web3", async () => {
    setup({ session: "web3", creditsQuote: null });
    const dialog = await open();
    expect(await within(dialog).findByText("The Credits price is unavailable right now: the MANA price feed is not answering. Try again in a moment.")).toHaveAttribute("data-tone", "warn");
    expect(within(dialog).getByText(/Your wallet pays the Ethereum network fee/)).not.toHaveAttribute("data-tone");
    const radios = within(dialog).getAllByRole("radio");
    expect(radios[0]).toBeChecked();
    expect(within(dialog).getByRole("button", { name: "Continue" })).toBeDisabled();
    fireEvent.click(radios[1]!);
    expect(within(dialog).getByRole("button", { name: "Continue" })).toBeEnabled();
  });

  it("registers with MANA through the registrar on Ethereum after the re-entry gate", async () => {
    const { wallet } = setup({ session: "web3" });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("radio", { name: /MANA on Ethereum/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Continue" }));
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Re-enter the NAME" }), { target: { value: "nacho" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const done = await screen.findByRole("dialog", { name: "Purchase complete!" });
    expect(within(done).getByRole("link", { name: "Use it for your World" })).toHaveAttribute("href", "/download/creator-hub");
    expect(wallet.sent.map((t) => [t.to, t.fn])).toEqual([
      [MAINNET.mana, "approve"],
      [MAINNET.nameController, "register"],
    ]);
  });

  it("asks a web3 wallet on Polygon to switch to Ethereum before a MANA registration", async () => {
    const { wallet } = setup({ session: "web3", chainId: 137 });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("radio", { name: /MANA on Ethereum/ }));
    fireEvent.click(await within(dialog).findByRole("button", { name: "Switch to Ethereum" }));
    await waitFor(() => expect(wallet.chainId).toBe(1));
  });

  it("registers with credits: the quote is authorized for the NAME and useCredits goes to the credit's manager", async () => {
    const credit = { id: `0x${"ab".repeat(32)}`, amount: "102000000000000000000", availableAmount: "102000000000000000000", expiresAt: 1, signature: "0x5151", contract: "0x000000000000000000000000000000000000c0de" };
    const { wallet, client } = setup({
      session: "web3",
      chainId: 137,
      extra: {
        "GET /shop-api/v1/names/credit-route": { body: { externalCall: { target: "0x000000000000000000000000000000000000e0e0", selector: "0x11223344", data: "0x", expiresAt: 1, salt: "0x01" }, customExternalCallSignature: "0x", quoteId: "q", estimatedRouteDuration: 1, fromChainId: "137", toChainId: "1" } },
        "POST /shop-api/v1/credit-authorizations": { body: { credit, maxCreditedValue: credit.amount, usdCents: 5000, oracleRate: "1" } },
        "POST /shop-api/v1/credit-authorizations/submitted": { body: { recorded: 1 } },
      },
    });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Continue" }));
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Re-enter the NAME" }), { target: { value: "Nacho" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    expect(await screen.findByRole("dialog", { name: "Purchase complete!" })).toBeInTheDocument();
    expect(wallet.sent[0]).toMatchObject({ to: credit.contract, fn: "useCredits" });
    expect(JSON.parse(client.requests.find((r) => r.url.endsWith("/credit-authorizations"))!.body!)).toMatchObject({ usdPriceCents: 5000, name: "Nacho" });
  });

  it("shows NAME credits being closed with the reason, and lets a web3 buyer choose MANA themselves", async () => {
    setup({ session: "web3", chainId: 137, extra: { "GET /shop-api/v1/names/credit-route": { status: 404, body: { error: "Name registration is not enabled", code: "NAMES_DISABLED" } } } });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Continue" }));
    fireEvent.change(within(dialog).getByRole("textbox", { name: "Re-enter the NAME" }), { target: { value: "Nacho" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    expect(await screen.findByText("Registering a NAME with Credits is not available right now. Nothing was charged.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    const again = await screen.findByRole("dialog", { name: "Buy Nacho.dcl.eth" });
    expect(within(again).getAllByRole("radio")[0]).toBeChecked();
    expect(within(again).getByText(/You can still register it with MANA/)).toBeInTheDocument();
  });

  it("offers no Credits and MANA split: the credits node authorizes no part of a NAME", async () => {
    setup({ session: "web3", balanceCents: 3_000, polygonMana: 1_000n * MANA });
    const dialog = await open();
    const radios = await within(dialog).findAllByRole("radio");
    expect(radios[0]).toBeChecked();
    expect(radios.map((r) => r.closest("label")!.textContent)).not.toContainEqual(expect.stringMatching(/Credits and MANA/));
    expect(within(dialog).queryByRole("radio", { name: /Credits and MANA/ })).toBeNull();
  });
});

describe("a NAME resale link while the Marketplace has not answered", () => {
  it("waits instead of mounting the claim page, and reads nothing", async () => {
    primeRemoteFlags(null);
    vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(() => {})));
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    const client = stubClient({});
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    expect(await screen.findByTestId("names-pending")).toHaveAttribute("aria-busy", "true");
    expect(screen.queryByRole("textbox")).toBeNull();
    expect(client.requests).toHaveLength(0);
  });
});

describe("NAMEs being resold", () => {
  beforeEach(() => marketplaceOn());
  it("lists NAME resales with their MANA price and links to the token page", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": { body: { data: [nameResult("Nacho", { price: (250n * MANA).toString() })], total: 1 } } });
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    const card = await screen.findByRole("link", { name: "Nacho.dcl.eth, 250 MANA" });
    expect(card).toHaveAttribute("href", `/shop/token/${NET.nameRegistrar}/1`);
    expect(screen.getByText("Decentraland Name · Ethereum")).toBeVisible();
    const q = new URL(client.requests[0]!.url).searchParams;
    expect([q.get("category"), q.get("isOnSale")]).toEqual(["ens", "true"]);
    expect(screen.getByText(/This is a resale: the seller is paid in MANA\./)).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/credit/i);
  });

  it("says the index is catching up instead of an empty market", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": { status: 503, body: { error: "Service Unavailable", message: "nft-indexer is catching up" } } });
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    expect(await screen.findByText(/nft-indexer is catching up.*not an empty market/)).toBeInTheDocument();
  });

  describe("the MANA price range", () => {
    const Search = () => <output data-testid="search">{useLocation().search}</output>;
    const browse = (path: string, results = [nameResult("Nacho", { price: (5n * MANA).toString() })]) => {
      const client = stubClient({ "GET /shop-api/v1/nfts": { body: { data: results, total: results.length } } });
      render(
        <ShopHarness session="web3" path={path} route="/shop/names">
          <NamesHub client={client} />
          <Search />
        </ShopHarness>,
      );
      const sent = () => client.requests.filter((r) => r.url.includes("/v1/nfts")).map((r) => new URL(r.url).searchParams);
      return { client, sent };
    };

    it("asks for the range in MANA, the unit /v1/nfts reads, and keeps it in the URL", async () => {
      const { sent } = browse("/shop/names?section=resale");
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      expect([sent()[0]!.get("minPrice"), sent()[0]!.get("maxPrice")]).toEqual([null, null]);
      fireEvent.change(screen.getByRole("textbox", { name: "Minimum price in MANA" }), { target: { value: "1.5" } });
      fireEvent.change(screen.getByRole("textbox", { name: "Maximum price in MANA" }), { target: { value: " 20 " } });
      fireEvent.submit(screen.getByRole("form", { name: "Price in MANA" }));
      await waitFor(() => expect(sent()).toHaveLength(2));
      expect([sent()[1]!.get("minPrice"), sent()[1]!.get("maxPrice")]).toEqual(["1.5", "20"]);
      const search = new URLSearchParams(screen.getByTestId("search").textContent!);
      expect([search.get("minPrice"), search.get("maxPrice"), search.get("section")]).toEqual(["1.5", "20", "resale"]);
    });

    it("applies the range when the focus leaves it, not while moving between its boxes", async () => {
      const { sent } = browse("/shop/names?section=resale");
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      const min = screen.getByRole("textbox", { name: "Minimum price in MANA" });
      const max = screen.getByRole("textbox", { name: "Maximum price in MANA" });
      fireEvent.change(min, { target: { value: "3" } });
      fireEvent.blur(min, { relatedTarget: max });
      expect(screen.getByTestId("search").textContent).not.toContain("minPrice");
      fireEvent.blur(max, { relatedTarget: null });
      await waitFor(() => expect(sent()).toHaveLength(2));
      expect([sent()[1]!.get("minPrice"), sent()[1]!.get("maxPrice")]).toEqual(["3", null]);
    });

    it("restores a range from the URL and drops a bound that is not a MANA amount", async () => {
      const { sent } = browse("/shop/names?section=resale&minPrice=2&maxPrice=lots");
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      expect(screen.getByRole("textbox", { name: "Minimum price in MANA" })).toHaveValue("2");
      expect(screen.getByRole("textbox", { name: "Maximum price in MANA" })).toHaveValue("");
      expect([sent()[0]!.get("minPrice"), sent()[0]!.get("maxPrice")]).toEqual(["2", null]);
    });

    it("holds back a bound that is not an amount, or a minimum above the maximum, and says why", async () => {
      const { sent } = browse("/shop/names?section=resale");
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      const min = screen.getByRole("textbox", { name: "Minimum price in MANA" });
      const max = screen.getByRole("textbox", { name: "Maximum price in MANA" });
      const form = screen.getByRole("form", { name: "Price in MANA" });
      fireEvent.change(min, { target: { value: "ten" } });
      fireEvent.submit(form);
      expect(screen.getByRole("alert")).toHaveTextContent("Enter a MANA amount, such as 10 or 2.5.");
      expect(min).toHaveAttribute("aria-invalid", "true");
      fireEvent.change(min, { target: { value: "30" } });
      fireEvent.change(max, { target: { value: "10" } });
      fireEvent.submit(form);
      expect(screen.getByRole("alert")).toHaveTextContent("The minimum is above the maximum.");
      expect(sent()).toHaveLength(1);
      fireEvent.change(max, { target: { value: "40" } });
      expect(screen.queryByRole("alert")).toBeNull();
      fireEvent.submit(form);
      await waitFor(() => expect(sent()).toHaveLength(2));
    });

    it("reads zero as no bound, refuses an amount past uint256, and asks for live listings with a range", async () => {
      const { sent } = browse("/shop/names?section=resale&onlyOnSale=false&minPrice=0");
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      expect([sent()[0]!.get("minPrice"), sent()[0]!.get("isOnSale")]).toEqual([null, null]);
      const min = screen.getByRole("textbox", { name: "Minimum price in MANA" });
      const max = screen.getByRole("textbox", { name: "Maximum price in MANA" });
      const form = screen.getByRole("form", { name: "Price in MANA" });
      fireEvent.change(max, { target: { value: "1" + "0".repeat(60) } });
      fireEvent.submit(form);
      expect(screen.getByRole("alert")).toHaveTextContent("Enter a MANA amount");
      fireEvent.change(min, { target: { value: "0.0" } });
      fireEvent.change(max, { target: { value: " 8 " } });
      fireEvent.submit(form);
      await waitFor(() => expect(sent()).toHaveLength(2));
      expect([sent()[1]!.get("minPrice"), sent()[1]!.get("maxPrice"), sent()[1]!.get("isOnSale")]).toEqual([null, "8", "true"]);
      expect([min, max].map((b) => (b as HTMLInputElement).value)).toEqual(["", "8"]);
    });

    it("says when nothing on resale falls in the range", async () => {
      browse("/shop/names?section=resale&maxPrice=1", []);
      expect(await screen.findByText("No NAMEs on resale in this price range")).toBeInTheDocument();
    });
  });
});
