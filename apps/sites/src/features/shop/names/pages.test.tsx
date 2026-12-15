// @vitest-environment jsdom
import "../test-setup";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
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
import NamesPage from "./NamesPage";
import { interimNameOffer, NameAlreadyRegisteredError } from "./offer";
import { RESUME_NAME_KEY } from "./resume";
import { takeTopUpReturn } from "../credits/returns";
import type { EvmAddress } from "@shop/model/address";
import type { PurchaseOffer } from "@shop/model/purchase";
import { nameRegistration } from "@shop/payment/fixtures";
import { isIapMode, resetIapModeCache } from "@dcl/one-ui/apps/shop/iap";
import { primeRemoteFlags } from "@dcl/one-ui/apps/shop/remote-flags";
import { createFakeChain, createFakeRelay } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { setShopChainReader } from "@/data/lib/shop/checkout/chain/rpc";
import { requireContracts } from "@/data/lib/shop/checkout/chain/contracts";
import { registerBoundSigner } from "@shop/market/lib/intentProvider";
import { NAME_ROUTE_SELECTOR, nameRouteBinding } from "@shop/market/lib/purchaseIntent";

// The book lists no NAME executor while the registry lists none: here one is paired with the Shop's Polygon CreditsManager,
// for the routes an in-app wallet signs.
const NAME_EXECUTOR = "0x000000000000000000000000000000000000e0e0";
vi.mock("@shop/checkout/chain/contracts", async (original) => {
  const real = await original<typeof import("@shop/checkout/chain/contracts")>();
  const { evmAddress } = await import("@shop/model/address");
  return {
    ...real,
    createShopContracts: (configured: Parameters<typeof real.createShopContracts>[0]) => {
      const book = real.createShopContracts(configured);
      return real.createShopContracts(configured, (chainId) => {
        const manager = chainId === 137 ? book.chainContracts(chainId)?.creditsManager : null;
        return manager ? { executor: evmAddress("0x000000000000000000000000000000000000e0e0"), creditsManager: manager.address } : null;
      });
    },
  };
});

const MANA = 10n ** 18n;
const BUYER = "0x0000000000000000000000000000000000000b0b";
const OTHER = "0x0000000000000000000000000000000000000c0c";
const MAINNET = LAND_NETWORKS[CHAIN.ETHEREUM]!;
// The transaction opens in a new tab: the link's name says so, and its mark is only drawn.
const TX_LINK = "View transaction (opens in a new tab)";
// A relayed `useCredits` transaction, for a web2 account's purchase.
const RELAYED_TX = `0x${"ee".repeat(32)}`;
// `balanceOf(address)`'s selector.
const BALANCE_OF = "0x70a08231";
/** The node's answer to a Credits balance read: `cents` in USD, 10 cents a Credit. */
const balance = (cents: number) => ({ body: { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: cents, credits: cents / 10 } } });
/** An SVG of the test's own that takes focus (its own tabindex), added at the end of `parent`. */
const focusableSvg = (parent: Element) => {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("tabindex", "0");
  parent.appendChild(svg);
  return svg;
};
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
  /** The history state the page is opened with, as a navigation to it leaves it. */
  state?: unknown;
  /** The Shop client's request signer, in place of the stub's (one that waits, to hold a request while it is signed). */
  sign?: ShopSigner["sign"];
  /** The registration's waits and the Across poll, in place of the default (filled at once). */
  timing?: typeof timing;
  /** The dialog's Ethereum MANA balance answers once this settles, so a test can answer it after the Credits one. */
  ethManaGate?: Promise<void>;
  /** A web2 account's purchase: the host's provider is the fake wallet, and `useCredits` is relayed as `RELAYED_TX`. */
  relayed?: boolean;
  /** A web2 account's purchase signed and relayed as the dialog does it: the host's provider is the fake wallet. */
  inAppWallet?: boolean;
};

/** Where the page left the URL, and the history state of that entry. */
const Where = () => {
  const { pathname, search, state } = useLocation();
  return (
    <>
      <output data-testid="location">{pathname + search}</output>
      <output data-testid="location-state">{JSON.stringify(state)}</output>
    </>
  );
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
  const dialogReader = (chainId: number) => ({
    chainId,
    call: async (to: string, data: Hex) => {
      if (o.ethManaGate && chainId === CHAIN.ETHEREUM && to.toLowerCase() === MAINNET.mana.toLowerCase() && data.startsWith(BALANCE_OF)) await o.ethManaGate;
      return reader(chainId).call(to, data);
    },
  });
  const client = stubClient({
    "POST /shop-api/v1/credit-quotes": { body: { items: [], amounts: [o.creditsQuote === undefined ? "500" : o.creditsQuote] } },
    "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": { body: { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: o.balanceCents ?? 10_000, credits: (o.balanceCents ?? 10_000) / 10 } } },
    "GET /shop-api/v1/packs": { body: { packs: [{ id: "p1", usd: 10, credits: 100, recommended: false, order: 1 }, { id: "p2", usd: 50, credits: 500, recommended: true, order: 2 }] } },
    ...o.extra,
  }, o.sign ? { sign: o.sign } : {});
  const offerSource = interimNameOffer({ client, reader: reader(1), chainId: 1 });
  // Stable across a re-render (the session ending), as the page's own props are.
  const loadBanned = async () => ["banned"];
  const tree = (session: Setup["session"], account: string = BUYER) => (
    <ShopHarness session={session} account={account} provider={session === "web3" ? wallet : null} path={o.path ?? "/shop/names"} state={o.state} route="/shop/names" host={o.relayed || o.inAppWallet ? { ...o.host, provider: () => wallet } : o.host}>
      <>
        <NamesHub client={client} offerSource={offerSource} loadBanned={loadBanned} debounceMs={0} modal={{ readerFor: dialogReader, timing: o.timing ?? timing, ...(o.relayed ? { submitUseCredits: async () => RELAYED_TX } : {}) }} />
        <Where />
      </>
    </ShopHarness>
  );
  const view = render(tree(o.session));
  /** The session ends while the page stays open. */
  const signOut = () => view.rerender(tree("signedOut"));
  /** The session changes while the page stays open: the NAME's check runs again, so the dialog unmounts and remounts. */
  const switchTo = (session: Setup["session"], account: string = BUYER) => view.rerender(tree(session, account));
  return { wallet, client, view, signOut, switchTo };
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

describe("the NAMEs page's pills and nametag", () => {
  it("offers RESALE NAME only to a web3 session with the Marketplace, and switches the section in the URL", async () => {
    onTestFinished(marketplaceOn());
    setup({ session: "web3", extra: { "GET /shop-api/v1/nfts": { body: { data: [], total: 0 } } } });
    const pills = screen.getByRole("tablist", { name: "NAMEs" });
    expect(within(pills).getByRole("tab", { name: "Unique NAME" })).toHaveAttribute("aria-selected", "true");
    fireEvent.click(within(pills).getByRole("tab", { name: "Resale NAME" }));
    expect(screen.getByTestId("location")).toHaveTextContent("/shop/names?section=resale");
    expect(await screen.findByTestId("names-filters")).toBeInTheDocument();
    fireEvent.click(within(screen.getByRole("tablist", { name: "NAMEs" })).getByRole("tab", { name: "Unique NAME" }));
    expect(screen.getByTestId("location")).toHaveTextContent(/^\/shop\/names$/);
  });

  it("without the Marketplace shows UNIQUE NAME alone, and a resale link lands on it with the section dropped", async () => {
    onTestFinished(marketplaceOn());
    setup({ session: "web2", path: "/shop/names?section=resale" });
    const pills = screen.getByRole("tablist", { name: "NAMEs" });
    expect(within(pills).getAllByRole("tab").map((b) => b.textContent)).toEqual(["Unique NAME"]);
    expect(screen.getByTestId("names-hero")).toBeInTheDocument();
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/shop\/names$/));
  });

  it("mirrors the typed NAME in the nametag over the avatar, and reads the placeholder while it is empty", async () => {
    setup({ session: "web2" });
    const tag = screen.getByTestId("names-nametag");
    expect(tag).toHaveTextContent("YourName");
    type("Nacho");
    expect(tag).toHaveTextContent("Nacho");
    expect(screen.getByText("5/15")).toBeInTheDocument();
  });

  it("draws the visitor's full-body render under the nametag", () => {
    render(
      <ShopHarness session="web2" path="/shop/names" route="/shop/names">
        <NamesPage avatar="https://example.com/body.png" loadBanned={async () => []} />
      </ShopHarness>,
    );
    expect(screen.getByTestId("names-hero").querySelector("img[src='https://example.com/body.png']")).not.toBeNull();
  });
});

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
    expect(screen.getByText("This NAME is taken. Choose another NAME or make an offer to the owner.")).toBeInTheDocument();
    expect(screen.queryByText("5/15")).toBeNull();
    // As the design draws it: disabled, still showing the registration price, which it reads out too.
    const claim = screen.getByRole("button", { name: "Claim name for 500 Credits" });
    expect(claim).toBeDisabled();
    expect(claim).toHaveTextContent("500");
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

  it("an offer the rule judges a resale is a taken NAME: no credits wording, a link to the resale browse", async () => {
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
    expect(screen.getByTestId("names-claim")).toBeDisabled();
    expect(screen.queryByText(/Credits/)).toBeNull();
  });

  it("shows a NAME it couldn't check as an error with TRY AGAIN in place of the counter, and checks it again", async () => {
    let down = true;
    const offerSource = vi.fn(async (label: string): Promise<PurchaseOffer> => {
      throw down ? new Error("down") : new NameAlreadyRegisteredError(label);
    });
    render(
      <ShopHarness session="web2" path="/shop/names" route="/shop/names">
        <NamesHub offerSource={offerSource} loadBanned={async () => []} debounceMs={0} />
      </ShopHarness>,
    );
    type("Nacho");
    expect(await screen.findByText("We couldn’t check that NAME right now.")).toBeInTheDocument();
    expect(screen.queryByText("5/15")).toBeNull();
    // TRY AGAIN sits between the field and CLAIM NAME, which can't be reached while it shows.
    expect(screen.getByTestId("names-claim")).toBeDisabled();
    down = false;
    const calls = offerSource.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("This NAME is taken. Choose another NAME.")).toBeInTheDocument();
    expect(offerSource.mock.calls.length).toBeGreaterThan(calls);
  });

  it("shows a banned NAME as an error with no action", async () => {
    setup({ session: "web2" });
    type("banned");
    expect(await screen.findByText("This NAME is not available.")).toBeInTheDocument();
    expect(screen.queryByText("6/15")).toBeNull();
    expect(screen.queryByRole("link", { name: "Make offer" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
  });

  it("sends a signed-out visitor to sign in", async () => {
    const onSignIn = vi.fn();
    setup({ session: "signedOut", host: { onSignIn } });
    type("Nacho");
    await screen.findByText("Nacho is available!");
    fireEvent.click(screen.getByRole("button", { name: "Claim name for 500 Credits" }));
    expect(onSignIn).toHaveBeenCalled();
  });

  it("opens the buy dialog on the NAME a link names, as the in-world Shop's CLAIM NAME sends it", async () => {
    setup({ session: "web2", path: "/shop/names?name=Nacho" });
    expect(within(await screen.findByRole("dialog", { name: "Buy NAME" })).getByText("Nacho.dcl.eth")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Search for a NAME" })).toHaveValue("Nacho");
  });

  it("keeps the link's other parameters, and takes its NAME over a stashed top-up's", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Stashed");
    setup({ session: "web2", path: "/shop/names?name=Nacho&utm_source=bevy-web-client" });
    expect(within(await screen.findByRole("dialog", { name: "Buy NAME" })).getByText("Nacho.dcl.eth")).toBeInTheDocument();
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
    expect(within(await screen.findByRole("dialog", { name: "Buy NAME" })).getByText("Nacho.dcl.eth")).toBeInTheDocument();
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
  });

  it("back from the pack checkout a NAME's top-up started: Credits added, and DONE goes on to Confirm the same NAME", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    setup({ session: "web2", state: { resumeCheckout: true, topUpOrder: "o1", creditsAdded: 500, creditsFor: BUYER } });
    const dialog = await screen.findByRole("dialog", { name: "Purchase complete!" });
    expect(within(dialog).getByText(/Your purchase was successful!/)).toHaveTextContent("Your purchase was successful! 500 Credits added to your account.");
    expect(within(dialog).getByTestId("credits-card-art")).toBeInTheDocument();
    const done = within(dialog).getByRole("button", { name: "Done" });
    await waitFor(() => expect(done).toHaveFocus());
    fireEvent.click(done);
    expect(dialog).toHaveAccessibleName("Buy NAME");
    expect(within(dialog).getByText("Nacho.dcl.eth")).toBeInTheDocument();
    const field = within(dialog).getByRole("textbox", { name: "Re-enter the NAME" });
    expect(field).toHaveValue("");
    expect(field).toHaveFocus();
    // The state is taken: a reload of this entry opens nothing.
    expect(screen.getByTestId("location")).toHaveTextContent(/^\/shop\/names$/);
    expect(screen.getByTestId("location-state")).toHaveTextContent(/^null$/);
  });

  it("Credits added with no NAME saved (a reload, or Back to the entry): nothing opens", async () => {
    setup({ session: "web2", state: { resumeCheckout: true, topUpOrder: "o1", creditsAdded: 500, creditsFor: BUYER } });
    await screen.findByRole("textbox", { name: "Search for a NAME" });
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("a dialog Credits added opened, once closed, opens on Confirm the next time", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    setup({ session: "web2", state: { creditsAdded: 500, creditsFor: BUYER } });
    const dialog = await screen.findByRole("dialog", { name: "Purchase complete!" });
    fireEvent.keyDown(dialog, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    fireEvent.click(screen.getByRole("button", { name: /^Claim/ }));
    expect(await screen.findByRole("dialog", { name: "Buy NAME" })).toBeInTheDocument();
  });

  it("Credits added shows once: after DONE, a session change that remounts the dialog opens it on Confirm", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    const { switchTo } = setup({ session: "web2", state: { creditsAdded: 500, creditsFor: BUYER } });
    const dialog = await screen.findByRole("dialog", { name: "Purchase complete!" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
    expect(dialog).toHaveAccessibleName("Buy NAME");
    switchTo("web2");
    await waitFor(() => expect(screen.getByRole("dialog")).not.toBe(dialog));
    expect(screen.getByRole("dialog")).toHaveAccessibleName("Buy NAME");
    expect(screen.queryByText(/Credits added to your account/)).toBeNull();
  });

  it("Credits added for one account never shows for another, nor again once the first comes back", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    const { switchTo } = setup({
      session: "web2",
      state: { creditsAdded: 500, creditsFor: BUYER },
      extra: { [`GET /shop-api/v1/users/${OTHER}/credits`]: { body: { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: 0, credits: 0 } } } },
    });
    const added = await screen.findByRole("dialog", { name: "Purchase complete!" });
    switchTo("web2", OTHER);
    await waitFor(() => expect(screen.getByRole("dialog")).not.toBe(added));
    const other = screen.getByRole("dialog");
    expect(other).toHaveAccessibleName("Buy NAME");
    expect(screen.queryByText(/Credits added to your account/)).toBeNull();
    switchTo("web2", BUYER);
    await waitFor(() => expect(screen.getByRole("dialog")).not.toBe(other));
    expect(screen.getByRole("dialog")).toHaveAccessibleName("Buy NAME");
    expect(screen.queryByText(/Credits added to your account/)).toBeNull();
  });

  it("Credits added for a saved NAME whose dialog never opened stays out of a Claim for another NAME", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    setup({ session: "web2", state: { creditsAdded: 500, creditsFor: BUYER } });
    // The buyer types another NAME before the saved one's check answers: its dialog never opens.
    type("Other");
    await screen.findByText("Other is available!");
    fireEvent.click(screen.getByRole("button", { name: /^Claim/ }));
    const dialog = await screen.findByRole("dialog", { name: "Buy NAME" });
    expect(within(dialog).getByText("Other.dcl.eth")).toBeInTheDocument();
    expect(screen.queryByText(/Credits added to your account/)).toBeNull();
  });

  it("Credits added the credits page didn't bind to an account opens on Confirm", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Nacho");
    setup({ session: "web2", state: { creditsAdded: 500 } });
    expect(await screen.findByRole("dialog", { name: "Buy NAME" })).toBeInTheDocument();
  });

  it("a NAME a link names opens on Confirm even with Credits added: only the saved NAME's checkout added them", async () => {
    sessionStorage.setItem(RESUME_NAME_KEY, "Stashed");
    setup({ session: "web2", path: "/shop/names?name=Nacho", state: { creditsAdded: 500, creditsFor: BUYER } });
    expect(within(await screen.findByRole("dialog", { name: "Buy NAME" })).getByText("Nacho.dcl.eth")).toBeInTheDocument();
  });
});

describe("the NAME buy dialog", () => {
  const open = async () => {
    type("Nacho");
    await screen.findByText("Nacho is available!");
    fireEvent.click(screen.getByRole("button", { name: /^Claim/ }));
    const dialog = await screen.findByRole("dialog", { name: "Buy NAME" });
    expect(within(dialog).getByText("Nacho.dcl.eth")).toBeInTheDocument();
    return dialog;
  };
  const field = (dialog: HTMLElement) => within(dialog).getByRole("textbox", { name: "Re-enter the NAME" });
  const reenter = (dialog: HTMLElement, value: string) => fireEvent.change(field(dialog), { target: { value } });
  const rows = async (dialog: HTMLElement) => within(await within(dialog).findByRole("group", { name: "Payment method" })).getAllByRole("radio");
  const title = (dialog: HTMLElement) => within(dialog).getByRole("heading").firstElementChild as HTMLElement;
  /** Not enough funds: BUY CREDITS opens the Buy Credits step, and its packs show. */
  const toPacks = async (dialog: HTMLElement) => {
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    expect(dialog).toHaveAccessibleName("Buy Credits");
    return within(dialog).findByRole("group", { name: "Choose a Credits pack" });
  };
  /** The Buy Credits step's own BUY CREDITS (Confirm's opens the step). */
  const orderPack = async (dialog: HTMLElement) => fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));

  it("gives a web3 wallet the payment rows, Credits first and selected, Ethereum MANA second", async () => {
    setup({ session: "web3" });
    const dialog = await open();
    const radios = await rows(dialog);
    expect(radios.map((r) => r.getAttribute("aria-labelledby") && document.getElementById(r.getAttribute("aria-labelledby")!)!.textContent)).toEqual(["Credits", "Ethereum MANA"]);
    expect(radios.map((r) => (r as HTMLInputElement).checked)).toEqual([true, false]);
    expect(radios[1]).toHaveAccessibleDescription(/1 Credit = 0\.2 MANA$/);
  });

  it("Escape returns focus to Claim without sending a NAME purchase", async () => {
    const { wallet } = setup({ session: "web3" });
    type("Nacho");
    await screen.findByText("Nacho is available!");
    const claim = screen.getByRole("button", { name: /^Claim/ });
    claim.focus();
    fireEvent.click(claim);
    const dialog = await screen.findByRole("dialog", { name: "Buy NAME" });
    expect(dialog.tagName).toBe("DIALOG");
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(dialog).not.toBeInTheDocument();
    expect(claim).toHaveFocus();
    expect(wallet.sent).toHaveLength(0);
  });

  it("offers a web2 account credits only, straight to the confirmation, with its balance in the header", async () => {
    setup({ session: "web2" });
    const dialog = await open();
    expect(within(dialog).queryByRole("radio")).toBeNull();
    expect(field(dialog)).toBeInTheDocument();
    expect(dialog.textContent).not.toMatch(/MANA/);
    expect(await within(dialog).findByText("My Credits Balance:", { exact: false })).toHaveTextContent(/^My Credits Balance:\s*1,000/);
  });

  it("short on Credits while Ethereum MANA can pay: the Credits row is disabled and BUY pays with MANA", async () => {
    setup({ session: "web3", balanceCents: 1_000 });
    const dialog = await open();
    const [credits, mana] = await rows(dialog);
    await waitFor(() => expect(credits).toBeDisabled());
    expect(credits).not.toBeChecked();
    expect(mana).toBeChecked();
    expect(within(dialog).getByText("Not enough Credits")).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "Buy Credits" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeInTheDocument();
  });

  it("a disabled row can't be picked by a click, and the arrows don't move onto it", async () => {
    const user = userEvent.setup();
    setup({ session: "web3", balanceCents: 1_000 });
    const dialog = await open();
    const [credits, mana] = await rows(dialog);
    await waitFor(() => expect(credits).toBeDisabled());
    await user.click(within(dialog).getByText("Not enough Credits"));
    expect(mana).toBeChecked();
    mana!.focus();
    await user.keyboard("{ArrowUp}");
    expect(mana).toBeChecked();
    expect(credits).not.toBeChecked();
  });

  it("moves the choice with the arrow keys, and BUY pays with the checked row", async () => {
    const user = userEvent.setup();
    const { wallet } = setup({ session: "web3" });
    const dialog = await open();
    const [credits, mana] = await rows(dialog);
    credits!.focus();
    await user.keyboard("{ArrowDown}");
    expect(mana).toBeChecked();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    await screen.findByRole("dialog", { name: "Purchase complete!" });
    expect(wallet.sent.map((t) => t.fn)).toEqual(["approve", "register"]);
  });

  // The balances answer one after the other. A balance not known yet doesn't stop its row (the purchase checks it), so
  // a buyer can pick a row before its balance answers; one that answers short disables the row and the choice moves to
  // the row that can pay. Either way the checked row is the one BUY pays with, before a pick and after it.
  describe("when the two balances answer one after the other", () => {
    const deferred = () => {
      let resolve!: () => void;
      const promise = new Promise<void>((r) => (resolve = r));
      return { promise, resolve };
    };
    /** The Credits balance answers `cents` when `answer` is called, after Ethereum MANA's. */
    const creditsLate = (chainId: number, cents: number) => {
      const held = deferred();
      const { extra } = creditRoute();
      const credits = async () => {
        await held.promise;
        return balance(cents);
      };
      return { ...setup({ session: "web3", chainId, extra: { ...extra, "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": credits } }), answer: held.resolve };
    };
    /** The Ethereum MANA balance answers `ethMana` when `answer` is called, after the Credits one. */
    const manaLate = (chainId: number, ethMana: bigint) => {
      const held = deferred();
      return { ...setup({ session: "web3", chainId, ethMana, extra: creditRoute().extra, ethManaGate: held.promise }), answer: held.resolve };
    };
    const header = (dialog: HTMLElement) => within(dialog).findByText("My Credits Balance:", { exact: false });
    /** A row's described text: its balance ("— MANA" until it answers), price and rate. */
    const described = (row: HTMLElement) => (row.getAttribute("aria-describedby") ?? "").split(" ").map((id) => document.getElementById(id)?.textContent ?? "").join(" ");
    const buy = async (dialog: HTMLElement) => {
      reenter(dialog, "Nacho");
      fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
      await screen.findByRole("dialog", { name: "Purchase complete!" });
    };

    it("Credits answering short after a pick of Credits: the choice and the focus move to MANA, and BUY pays with MANA", async () => {
      const user = userEvent.setup();
      const { wallet, answer } = creditsLate(1, 1_000);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      expect(credits).toBeChecked();
      credits!.focus();
      await user.keyboard("{ArrowDown}{ArrowUp}");
      expect(credits).toBeChecked();
      expect(credits).toHaveFocus();
      answer();
      await waitFor(() => expect(credits).toBeDisabled());
      expect(mana).toBeChecked();
      expect(mana).toHaveFocus();
      await buy(dialog);
      expect(wallet.sent.map((t) => t.fn)).toEqual(["approve", "register"]);
    });

    it("Credits answering in full after a pick of MANA: the pick holds and BUY pays with MANA", async () => {
      const user = userEvent.setup();
      const { wallet, answer } = creditsLate(1, 10_000);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      credits!.focus();
      await user.keyboard("{ArrowDown}");
      expect(mana).toBeChecked();
      answer();
      expect(await header(dialog)).toHaveTextContent(/^My Credits Balance:\s*1,000/);
      expect(mana).toBeChecked();
      expect(credits).toBeEnabled();
      await buy(dialog);
      expect(wallet.sent.map((t) => t.fn)).toEqual(["approve", "register"]);
    });

    it("Ethereum MANA answering short after a pick of MANA: the choice and the focus move to Credits, and BUY pays with Credits", async () => {
      const user = userEvent.setup();
      const { wallet, answer } = manaLate(137, 1n * MANA);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      await header(dialog);
      expect(described(mana!)).toMatch(/^MANA Balance:\s*— MANA /);
      credits!.focus();
      await user.keyboard("{ArrowDown}");
      expect(mana).toBeChecked();
      expect(mana).toHaveFocus();
      answer();
      await waitFor(() => expect(mana).toBeDisabled());
      expect(credits).toBeChecked();
      expect(credits).toHaveFocus();
      await buy(dialog);
      expect(wallet.sent.map((t) => t.fn)).toEqual(["useCredits"]);
    });

    it("a row answering short while the buyer types the NAME leaves the focus in the field", async () => {
      const { answer } = creditsLate(1, 1_000);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      field(dialog).focus();
      answer();
      await waitFor(() => expect(credits).toBeDisabled());
      expect(mana).toBeChecked();
      expect(field(dialog)).toHaveFocus();
    });

    it("a row answering short while the focus is on an SVG in the dialog leaves it there: only the page counts as dropped focus", async () => {
      const { answer } = creditsLate(1, 1_000);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      // An SVG that takes focus with its own tabindex: not an HTML element, and not the page.
      const mark = focusableSvg(dialog);
      mark.focus();
      expect(mark).toHaveFocus();
      answer();
      await waitFor(() => expect(credits).toBeDisabled());
      expect(mana).toBeChecked();
      expect(mark).toHaveFocus();
    });

    it("both balances answering short after a pick: the rows give way to Not enough funds and the focus goes to BUY CREDITS", async () => {
      const user = userEvent.setup();
      const creditsHeld = deferred();
      const manaHeld = deferred();
      const { extra } = creditRoute();
      const credits = async () => {
        await creditsHeld.promise;
        return balance(1_000);
      };
      setup({ session: "web3", chainId: 1, ethMana: 1n * MANA, ethManaGate: manaHeld.promise, extra: { ...extra, "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": credits } });
      const dialog = await open();
      const [creditsRow, mana] = await rows(dialog);
      creditsRow!.focus();
      await user.keyboard("{ArrowDown}{ArrowUp}");
      expect(creditsRow).toHaveFocus();
      creditsHeld.resolve();
      await waitFor(() => expect(creditsRow).toBeDisabled());
      expect(mana).toHaveFocus();
      manaHeld.resolve();
      const buyCredits = await within(dialog).findByRole("button", { name: "Buy Credits" });
      expect(within(dialog).queryByRole("radio")).toBeNull();
      expect(buyCredits).toHaveFocus();
    });

    it("the last row able to pay answering short, with the Credits price unavailable: the focus goes to the title", async () => {
      const held = deferred();
      setup({ session: "web3", chainId: 1, creditsQuote: null, ethMana: 1n * MANA, ethManaGate: held.promise });
      const dialog = await open();
      const [creditsRow, mana] = await rows(dialog);
      expect(creditsRow).toBeDisabled();
      expect(mana).toBeChecked();
      mana!.focus();
      held.resolve();
      await waitFor(() => expect(mana).toBeDisabled());
      expect(within(dialog).getAllByRole("radio")).toHaveLength(2);
      expect(within(dialog).getByText("Buy NAME", { selector: "[tabindex='-1']" })).toHaveFocus();
    });

    it("Ethereum MANA answering in full with Credits checked: Credits stays checked and BUY pays with Credits", async () => {
      const { wallet, answer } = manaLate(137, 500n * MANA);
      const dialog = await open();
      const [credits, mana] = await rows(dialog);
      await header(dialog);
      expect(described(mana!)).toMatch(/^MANA Balance:\s*— MANA /);
      expect(credits).toBeChecked();
      answer();
      await waitFor(() => expect(described(mana!)).toMatch(/^MANA Balance:\s*500 MANA /));
      expect(credits).toBeChecked();
      await buy(dialog);
      expect(wallet.sent.map((t) => t.fn)).toEqual(["useCredits"]);
    });
  });

  it("no rail can pay: says how many Credits are short, and BUY CREDITS opens the Buy Credits step", async () => {
    setup({ session: "web3", balanceCents: 1_000, ethMana: 0n });
    const dialog = await open();
    expect(await within(dialog).findByText(/Insufficient Funds/)).toHaveTextContent("Insufficient Funds. You will need to buy 400 Credits to purchase this NAME.");
    expect(within(dialog).queryByRole("group", { name: "Payment method" })).toBeNull();
    expect(field(dialog)).toBeInTheDocument();
    const packs = await toPacks(dialog);
    expect(within(packs).getByRole("radio", { name: /500\s*Credits/ })).toBeChecked();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(dialog).toHaveAccessibleName("Buy NAME");
    expect(within(dialog).getByText("Nacho.dcl.eth")).toBeInTheDocument();
  });

  it("no rail can pay and the node's card switch is off: the shortfall and why, and no BUY CREDITS", async () => {
    const read = { credits: [], totalCredits: 0, totals: { expiring: 0, nonExpiring: 0 }, usd: { balanceCents: 1_000, credits: 100 }, cardPurchases: "paused" };
    setup({ session: "web3", balanceCents: 1_000, ethMana: 0n, extra: { "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": { body: read } } });
    const dialog = await open();
    expect(await within(dialog).findByText(/Insufficient Funds/)).toHaveTextContent("Insufficient Funds. You will need to buy 400 Credits to purchase this NAME.");
    expect(await within(dialog).findByTestId("namebuy-card-closed")).toHaveTextContent("Buying Credits by card is paused for now.");
    expect(within(dialog).queryByRole("button", { name: "Buy Credits" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
  });

  it("a pack order the switch refuses (closed since the dialog read it) names the switch", async () => {
    setup({
      session: "web2",
      balanceCents: 1_000,
      extra: { "POST /shop-api/v1/pack-orders": { status: 403, body: { ok: false, message: "card purchases are paused", code: "CARD_PURCHASES_PAUSED" } } },
    });
    const dialog = await open();
    await toPacks(dialog);
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Buying Credits by card is paused for now.");
  });

  it("Buy Credits: the shortfall with Learn more, the packs two to a row, the Total, then CANCEL and BUY CREDITS", async () => {
    setup({ session: "web3", balanceCents: 0, ethMana: 0n });
    const dialog = await open();
    const grid = await toPacks(dialog);
    expect(grid.classList).toContain(nameBuyStyles.packs);
    const warning = within(dialog).getByText(/Insufficient Funds/);
    expect(warning).toHaveTextContent("Insufficient Funds. You will need to buy 500 Credits to purchase this NAME. Learn more");
    expect(within(warning).getByRole("link", { name: /Learn more/ })).toHaveAttribute("href", "/shop/credits");
    expect(within(grid).getAllByRole("radio").map((r) => r.getAttribute("value"))).toEqual(["p1", "p2"]);
    expect(within(grid).getByRole("radio", { name: /500\s*Credits/ })).toHaveAccessibleDescription("$50.00");
    const total = within(dialog).getByTestId("namebuy-total");
    expect(total).toHaveTextContent(/Total.*500.*\$50\.00 USD/);
    fireEvent.click(within(grid).getByRole("radio", { name: /100\s*Credits/ }));
    expect(total).toHaveTextContent(/Total.*100.*\$10\.00 USD/);
    expect(within(dialog).getAllByRole("button").map((b) => b.textContent)).toEqual(expect.arrayContaining(["Cancel", "Buy Credits"]));
  });

  it.each(["the close button", "Escape"] as const)(
    "the Credits order being created: Completing transaction..., which the buyer can leave by %s, its late answer opening nothing",
    async (leave) => {
      const assign = vi.fn();
      vi.stubGlobal("location", { ...window.location, assign });
      onTestFinished(() => {
        vi.unstubAllGlobals();
      });
      // The order doesn't answer until the buyer has left: a request that hangs.
      let answer = () => {};
      const answered = new Promise<void>((r) => (answer = r));
      const order: Answer = async () => {
        await answered;
        return { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } };
      };
      const { client } = setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": order } });
      const dialog = await open();
      await toPacks(dialog);
      await orderPack(dialog);
      const status = await within(dialog).findByText("Completing transaction...");
      expect(dialog).toHaveAccessibleName("Buy Credits");
      expect(status).toHaveFocus();
      expect(within(dialog).getByRole("progressbar", { name: "Purchase progress" })).toBeInTheDocument();
      // No footer: the dialog's own close is the only control.
      expect(within(dialog).getAllByRole("button").map((b) => b.getAttribute("aria-label") ?? b.textContent)).toEqual(["Close"]);
      if (leave === "Escape") fireEvent.keyDown(dialog, { key: "Escape" });
      else fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      answer();
      await new Promise((r) => setTimeout(r, 20));
      expect(client.requests.filter((r) => r.url.endsWith("/pack-orders"))).toHaveLength(1);
      expect(assign).not.toHaveBeenCalled();
      expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
      expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
    },
  );

  it("an order that fails writes no NAME and no way back, and leaves the title focused over the error", async () => {
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { status: 500, body: { ok: false, message: "boom" } } } });
    const dialog = await open();
    await toPacks(dialog);
    await orderPack(dialog);
    expect(await within(dialog).findByText(/We couldn't start the Credits checkout/)).toBeInTheDocument();
    expect(dialog).toHaveAccessibleName("Buy Credits");
    expect(title(dialog)).toHaveFocus();
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
    expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
  });

  it("lets the buyer change the pack with the keyboard", async () => {
    const user = userEvent.setup();
    setup({ session: "web3", balanceCents: 0, ethMana: 0n });
    const dialog = await open();
    const packs = within(await toPacks(dialog));
    const recommended = await packs.findByRole("radio", { name: /500\s*Credits/ });
    recommended.focus();
    await user.keyboard("{ArrowLeft}");
    expect(packs.getByRole("radio", { name: /100\s*Credits/ })).toBeChecked();
  });

  it("starts a pack checkout for the shortfall and stashes the NAME to resume", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } } } });
    const dialog = await open();
    await toPacks(dialog);
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://checkout.stripe.test/o1"));
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBe("Nacho");
    // The way back is this page, for this order only: another order's grant does not bring the buyer back (taking the
    // hand-off clears it, so the second read is on a copy of the storage as the dialog left it).
    const left = Object.fromEntries(Object.keys(sessionStorage).map((k) => [k, sessionStorage.getItem(k)!]));
    expect(takeTopUpReturn(Date.now(), "o2")).toBeNull();
    for (const [k, v] of Object.entries(left)) sessionStorage.setItem(k, v);
    expect(takeTopUpReturn(Date.now(), "o1")?.path).toBe("/shop/names");
    vi.unstubAllGlobals();
  });

  it("an order whose NAME could not be saved opens its checkout, but leaves no way back: there is nothing to reopen", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://checkout.stripe.test/o1" } } } });
    const dialog = await open();
    await toPacks(dialog);
    const setItem = Storage.prototype.setItem;
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (key === RESUME_NAME_KEY) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    await orderPack(dialog);
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://checkout.stripe.test/o1"));
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
    expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
  });

  it("back from the checkout through the page cache: the Buy Credits step again, ready to order", async () => {
    vi.stubGlobal("location", { ...window.location, assign: vi.fn() });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": "pending" } });
    const dialog = await open();
    await toPacks(dialog);
    await orderPack(dialog);
    await within(dialog).findByText("Completing transaction...");
    // A page shown fresh (not from the cache) is not the one the buyer left: nothing changes.
    act(() => {
      window.dispatchEvent(new Event("pageshow"));
    });
    expect(within(dialog).getByText("Completing transaction...")).toBeInTheDocument();
    act(() => {
      const shown = new Event("pageshow") as PageTransitionEvent;
      Object.defineProperty(shown, "persisted", { value: true });
      window.dispatchEvent(shown);
    });
    expect(within(dialog).getByRole("group", { name: "Choose a Credits pack" })).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Buy Credits" })).toBeEnabled();
  });

  it("back through the page cache, another pack: the first BUY CREDITS orders it", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    let orders = 0;
    setup({
      session: "web2",
      balanceCents: 4_500,
      extra: {
        "POST /shop-api/v1/pack-orders": () => {
          orders += 1;
          // The first order is the one the buyer left for the checkout: its answer never comes back to this page.
          return orders === 1 ? new Promise(() => {}) : { body: { orderId: "o2", url: "https://checkout.stripe.test/o2" } };
        },
      },
    });
    const dialog = await open();
    const packs = await toPacks(dialog);
    expect(within(packs).getByRole("radio", { name: /100\s*Credits/ })).toBeChecked();
    await orderPack(dialog);
    await within(dialog).findByText("Completing transaction...");
    act(() => {
      const shown = new Event("pageshow") as PageTransitionEvent;
      Object.defineProperty(shown, "persisted", { value: true });
      window.dispatchEvent(shown);
    });
    const again = within(dialog).getByRole("group", { name: "Choose a Credits pack" });
    fireEvent.click(within(again).getByRole("radio", { name: /500\s*Credits/ }));
    await orderPack(dialog);
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://checkout.stripe.test/o2"));
    expect(orders).toBe(2);
    expect(within(dialog).queryByText(/We couldn't start the Credits checkout/)).toBeNull();
  });

  it("an order with no id opens its checkout, but leaves no way back to bind", async () => {
    const assign = vi.fn();
    vi.stubGlobal("location", { ...window.location, assign });
    onTestFinished(() => {
      vi.unstubAllGlobals();
    });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { url: "https://checkout.stripe.test/x" } } } });
    const dialog = await open();
    await toPacks(dialog);
    await orderPack(dialog);
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://checkout.stripe.test/x"));
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBe("Nacho");
    expect(takeTopUpReturn(Date.now())).toBeNull();
  });

  it("a top-up whose checkout redirect throws keeps no NAME to resume: no checkout opened", async () => {
    const assign = vi.fn(() => {
      throw new TypeError("Invalid URL");
    });
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://[" } } } });
    const dialog = await open();
    await toPacks(dialog);
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    expect(await within(dialog).findByText(/We couldn't start the Credits checkout/)).toBeInTheDocument();
    expect(assign).toHaveBeenCalledWith("https://[");
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
    expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
    vi.unstubAllGlobals();
  });

  it("a top-up whose NAME could not be saved and whose redirect throws leaves another checkout's NAME alone", async () => {
    const assign = vi.fn(() => {
      throw new TypeError("Invalid URL");
    });
    vi.stubGlobal("location", { ...window.location, assign });
    setup({ session: "web2", balanceCents: 1_000, extra: { "POST /shop-api/v1/pack-orders": { body: { orderId: "o1", url: "https://[" } } } });
    const dialog = await open();
    await toPacks(dialog);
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
    expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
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
    await toPacks(dialog);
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
    await toPacks(dialog);
    fireEvent.click(await within(dialog).findByRole("button", { name: "Buy Credits" }));
    await sent;
    view.unmount();
    answer();
    await new Promise((r) => setTimeout(r, 20));
    expect(client.requests.filter((r) => r.url.endsWith("/pack-orders"))).toHaveLength(1);
    expect(assign).not.toHaveBeenCalled();
    expect(sessionStorage.getItem(RESUME_NAME_KEY)).toBeNull();
    expect(takeTopUpReturn(Date.now(), "o1")).toBeNull();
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
    await toPacks(dialog);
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
    expect(await within(dialog).findByText(/Insufficient Funds/)).toHaveTextContent("You will need to buy 400 Credits");
    expect(within(dialog).queryByRole("button", { name: "Buy Credits" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
  });

  it("an unavailable credits price disables the Credits row with the reason; MANA is the choice for web3", async () => {
    setup({ session: "web3", creditsQuote: null });
    const dialog = await open();
    expect(await within(dialog).findByText("The Credits price is unavailable right now: the MANA price feed is not answering. Try again in a moment.")).toBeInTheDocument();
    const [credits, mana] = await rows(dialog);
    expect(credits).toBeDisabled();
    expect(mana).toBeChecked();
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
    reenter(dialog, "Nacho");
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeEnabled();
  });

  it("registers with MANA through the registrar on Ethereum after the re-entry gate", async () => {
    const { wallet } = setup({ session: "web3" });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("radio", { name: "Ethereum MANA" }));
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
    reenter(dialog, "nach");
    expect(within(dialog).getByText("Names do not match")).toBeInTheDocument();
    reenter(dialog, "nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const done = await screen.findByRole("dialog", { name: "Purchase complete!" });
    expect(within(done).getByText("Your purchase was successful! You can find your NAME in the My Items tab.")).toBeInTheDocument();
    expect(within(done).getByRole("button", { name: "My items" })).toBeInTheDocument();
    expect(within(done).getByRole("link", { name: "Assign to avatar" })).toHaveAttribute("href", "/shop/my-items?section=names");
    expect(within(done).getByRole("link", { name: TX_LINK }).getAttribute("href")).toMatch(/^https:\/\/etherscan\.io\/tx\//);
    expect(within(done).getByRole("link", { name: TX_LINK }).querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    expect(wallet.sent.map((t) => [t.to, t.fn])).toEqual([
      [MAINNET.mana, "approve"],
      [MAINNET.nameController, "register"],
    ]);
  });

  it("ASSIGN TO AVATAR opens the account's NAMEs in the page", async () => {
    setup({ session: "web3" });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("radio", { name: "Ethereum MANA" }));
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const done = await screen.findByRole("dialog", { name: "Purchase complete!" });
    // Routed in the page (the click's default is prevented), away from the NAMEs page this harness mounts.
    expect(fireEvent.click(within(done).getByRole("link", { name: "Assign to avatar" }))).toBe(false);
    await waitFor(() => expect(screen.queryByTestId("location")).toBeNull());
  });

  it("asks a web3 wallet on Polygon to switch to Ethereum before a MANA registration", async () => {
    const { wallet } = setup({ session: "web3", chainId: 137 });
    const dialog = await open();
    fireEvent.click(await within(dialog).findByRole("radio", { name: "Ethereum MANA" }));
    reenter(dialog, "Nacho");
    expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Switch to Ethereum" }));
    await waitFor(() => expect(wallet.chainId).toBe(1));
  });

  const creditRoute = (answer?: Answer) => {
    const credit = { id: `0x${"ab".repeat(32)}`, amount: "102000000000000000000", availableAmount: "102000000000000000000", expiresAt: 1, signature: "0x5151", contract: "0x000000000000000000000000000000000000c0de" };
    const route = { body: { externalCall: { target: "0x000000000000000000000000000000000000e0e0", selector: "0x11223344", data: "0x", expiresAt: 1, salt: "0x01" }, customExternalCallSignature: "0x", quoteId: "q", estimatedRouteDuration: 1, fromChainId: "137", toChainId: "1" } };
    return {
      credit,
      extra: {
        "GET /shop-api/v1/names/credit-route": answer ?? route,
        "POST /shop-api/v1/credit-authorizations": { body: { credit, maxCreditedValue: credit.amount, usdCents: 5000, oracleRate: "1" } },
        "POST /shop-api/v1/credit-authorizations/submitted": { body: { recorded: 1 } },
      } satisfies Record<string, Answer>,
      route,
    };
  };

  it("registers with credits: the quote is authorized for the NAME and useCredits goes to the credit's manager", async () => {
    const { credit, extra } = creditRoute();
    const { wallet, client } = setup({ session: "web3", chainId: 137, extra });
    const dialog = await open();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const done = await screen.findByRole("dialog", { name: "Purchase complete!" });
    expect(within(done).getByRole("link", { name: TX_LINK }).getAttribute("href")).toMatch(/^https:\/\/polygonscan\.com\/tx\//);
    expect(within(done).getByRole("link", { name: TX_LINK }).querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    expect(wallet.sent[0]).toMatchObject({ to: credit.contract, fn: "useCredits" });
    expect(JSON.parse(client.requests.find((r) => r.url.endsWith("/credit-authorizations"))!.body!)).toMatchObject({ usdPriceCents: 5000, name: "Nacho" });
  });

  it.each([
    ["complete", "filled", "Purchase complete!"],
    ["still crossing", "pending", "Your NAME is being registered"],
  ] as const)("a web2 account's purchase, %s, shows no transaction link: it was relayed for the account", async (_, across, outcome) => {
    // A web2 account's receipt is read from the chain's RPC through the relay's provider, not from its wallet. Only that
    // read is answered: anything else would leave the test for the network, so it is refused and recorded (a caller
    // may swallow the error, so the record is what fails the test).
    const unexpected: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as { id?: number; method?: string }) : null;
      if (body?.method === "eth_getTransactionReceipt") return new Response(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { status: "0x1" } }));
      const request = `${init?.method ?? "GET"} ${String(input)}${body?.method ? ` ${body.method}` : ""}`;
      unexpected.push(request);
      throw new Error(`unexpected network request: ${request}`);
    });
    const poll = { ...timing, acrossPoll: { ...timing.acrossPoll, fetchImpl: async () => new Response(JSON.stringify({ status: across, actionsSucceeded: true, fillTx: "0xfill" })) } };
    setup({ session: "web2", chainId: 137, relayed: true, timing: poll, extra: creditRoute().extra });
    const dialog = await open();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const done = await screen.findByRole("dialog", { name: outcome });
    expect(within(done).queryByRole("link", { name: /^View transaction/ })).toBeNull();
    expect(unexpected).toEqual([]);
  });

  it.each([
    ["signed", "Nacho"],
    ["refused", "Nach0"],
  ] as const)("a web2 account's Credits registration is signed through the in-app wallet's bound entry, held to the NAME it confirmed: a route for it %s, one for another refused", async (outcome, routed) => {
    // The in-app wallet signs only a useCredits that credits this NAME's price through the chain's CreditsManager, takes
    // no MANA a Credits purchase never showed, and runs a route the node bound to this NAME and account: the dialog hands
    // the relay a provider bound to what it confirmed.
    const chain = createFakeChain();
    setShopChainReader(chain);
    onTestFinished(() => setShopChainReader(null));
    const relay = createFakeRelay({ chain });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const body = typeof init?.body === "string" ? (JSON.parse(init.body) as { id?: number; method?: string }) : null;
      if (body?.method === "eth_getTransactionReceipt") return new Response(JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { status: "0x1" } }));
      return relay.fetchImpl(String(input), init ?? {});
    });
    // As the node issues them: a credit of the NAME's price on the chain's own CreditsManager (the relay refuses any
    // other), and a route it signed.
    const { credit, route, extra } = creditRoute();
    const price = NAME_PRICE_WEI.toString();
    const issued = { ...credit, amount: price, availableAmount: price, contract: requireContracts(CHAIN.POLYGON).creditsManager!.address };
    const authorized = { body: { credit: issued, maxCreditedValue: price, usdCents: 5000, oracleRate: "1" } };
    const externalCall = { ...route.body.externalCall, target: NAME_EXECUTOR, selector: NAME_ROUTE_SELECTOR, salt: `${nameRouteBinding(routed, BUYER)}${"02".repeat(16)}` };
    const signed = { body: { ...route.body, externalCall, customExternalCallSignature: `0x${"66".repeat(65)}` } };
    const { wallet } = setup({
      session: "web2",
      chainId: 137,
      inAppWallet: true,
      extra: { ...extra, "GET /shop-api/v1/names/credit-route": signed, "POST /shop-api/v1/credit-authorizations": authorized },
    });
    const signBound = vi.fn(async () => `0x${"11".repeat(64)}1b`);
    registerBoundSigner(wallet, signBound);
    const dialog = await open();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    if (outcome === "signed") {
      await screen.findByRole("dialog", { name: "Purchase complete!" });
      expect(signBound).toHaveBeenCalledTimes(1);
      expect(relay.posts).toHaveLength(1);
    } else {
      await within(dialog).findByText(/nothing was signed/);
      expect(signBound).not.toHaveBeenCalled();
      expect(relay.posts).toHaveLength(0);
    }
    expect(wallet.sent).toHaveLength(0);
  });

  it("a Credits registration still crossing links its Polygon transaction, though the new balance leaves only MANA able to pay", async () => {
    // The balance answers 1,000 Credits until the purchase is authorized, then 100: below the 500-Credit price, while
    // Ethereum MANA still covers the NAME, so the rows would now pick MANA.
    let purchased = false;
    const { extra } = creditRoute();
    const authorize = extra["POST /shop-api/v1/credit-authorizations"];
    const crossing = { ...timing, acrossPoll: { ...timing.acrossPoll, fetchImpl: async () => new Response(JSON.stringify({ status: "pending" })) } };
    setup({
      session: "web3",
      chainId: 137,
      timing: crossing,
      extra: {
        ...extra,
        "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": async () => balance(purchased ? 1_000 : 10_000),
        "POST /shop-api/v1/credit-authorizations": async () => {
          purchased = true;
          return authorize;
        },
      },
    });
    const dialog = await open();
    expect((await rows(dialog))[0]).toBeChecked();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const link = await within(await screen.findByRole("dialog", { name: "Your NAME is being registered" })).findByRole("link", { name: TX_LINK });
    // The reload has answered: the header shows the new balance (the figure, then its read text), and the link still
    // names the purchase's network.
    expect(await within(dialog).findByText("My Credits Balance:", { exact: false })).toHaveTextContent(/^My Credits Balance:\s*100100 Credits$/);
    expect(link.getAttribute("href")).toMatch(/^https:\/\/polygonscan\.com\/tx\//);
  });

  it("after a Credits purchase the header never shows the balance from before it, not even for a frame", async () => {
    let purchased = false;
    const { extra } = creditRoute();
    const authorize = extra["POST /shop-api/v1/credit-authorizations"];
    setup({
      session: "web3",
      chainId: 137,
      extra: {
        ...extra,
        "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": async () => balance(purchased ? 1_000 : 10_000),
        "POST /shop-api/v1/credit-authorizations": async () => {
          purchased = true;
          return authorize;
        },
      },
    });
    const dialog = await open();
    const line = () => [...dialog.querySelectorAll("span")].find((e) => e.textContent?.startsWith("My Credits Balance:"))?.textContent ?? null;
    await waitFor(() => expect(line()).toMatch(/1,000/));
    // Every DOM change while the outcome shows, read before React's passive effects (a microtask): the frames painted.
    const painted: (string | null)[] = [];
    const observer = new MutationObserver(() => {
      if (dialog.textContent?.includes("Purchase complete!")) painted.push(line());
    });
    observer.observe(dialog, { subtree: true, childList: true, characterData: true });
    onTestFinished(() => observer.disconnect());
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    await screen.findByRole("dialog", { name: "Purchase complete!" });
    await waitFor(() => expect(line()).toMatch(/^My Credits Balance:\s*100100 Credits$/));
    expect(painted.length).toBeGreaterThan(0);
    expect(painted.filter((text) => text?.includes("1,000"))).toEqual([]);
  });

  describe("when the server finds the Credits short (402): the balance shown was stale", () => {
    // The balance reads 1,000 Credits until the authorization answers 402; from then on it reads 0. `reread` holds the
    // read after the 402 (it answers when the promise does) or fails it; `first` fails the reads before it ("fails") or
    // holds them until it answers. `asked` is called when a read after the 402 reaches the node.
    const stale = (reread?: Promise<void> | "fails", first?: "fails" | Promise<void>, asked?: () => void) => {
      let spent = false;
      const { extra } = creditRoute();
      return {
        ...extra,
        "GET /shop-api/v1/users/0x0000000000000000000000000000000000000b0b/credits": async () => {
          if (!spent) {
            if (first === "fails") return { status: 503, body: { error: "unavailable" } };
            if (first) await first;
            return balance(10_000);
          }
          asked?.();
          if (reread === "fails") return { status: 503, body: { error: "unavailable" } };
          await reread;
          return balance(0);
        },
        "POST /shop-api/v1/credit-authorizations": async () => {
          spent = true;
          return { status: 402, body: { error: "Insufficient credits" } };
        },
      } satisfies Record<string, Answer>;
    };
    const shortAlert = async (dialog: HTMLElement) => {
      reenter(dialog, "Nacho");
      fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
      expect(await within(dialog).findByRole("alert")).toHaveTextContent("Your Credits balance does not cover this NAME. Top up to continue.");
      return within(dialog).getByRole("button", { name: "Try again" });
    };
    // TRY AGAIN waits in the Button's loading state: busy, unavailable, and a press does nothing.
    const busy = (button: HTMLElement) => button.getAttribute("aria-busy") === "true" && button.getAttribute("aria-disabled") === "true";
    const failOnce = async (dialog: HTMLElement) => {
      const tryAgain = await shortAlert(dialog);
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
      fireEvent.click(tryAgain);
    };

    it("TRY AGAIN offers MANA: the balance is read again and the Credits row turns short", async () => {
      setup({ session: "web3", chainId: 137, extra: stale() });
      const dialog = await open();
      const [credits] = await rows(dialog);
      await waitFor(() => expect(credits).toBeChecked());
      await failOnce(dialog);
      await waitFor(async () => expect((await rows(dialog))[0]).toBeDisabled());
      const [creditsAfter, mana] = await rows(dialog);
      expect(creditsAfter).not.toBeChecked();
      expect(mana).toBeChecked();
      // MANA pays on Ethereum and this wallet is on Polygon: BUY waits for the switch the status line offers.
      expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
      expect(within(dialog).getByRole("button", { name: "Switch to Ethereum" })).toBeEnabled();
    });

    it("TRY AGAIN waits for the balance read again: until it answers, it can't bring back the same Credits BUY", async () => {
      let answer!: () => void;
      let rereads = 0;
      setup({ session: "web3", chainId: 137, extra: stale(new Promise<void>((resolve) => (answer = resolve)), undefined, () => rereads++) });
      const dialog = await open();
      await waitFor(async () => expect((await rows(dialog))[0]).toBeChecked());
      const tryAgain = await shortAlert(dialog);
      expect(busy(tryAgain)).toBe(true);
      // The balance is being read again and hasn't answered: a press now must not bring Confirm back. The press runs in
      // `act`, so the dialog would already show Confirm if it did.
      await waitFor(() => expect(rereads).toBe(1));
      fireEvent.click(tryAgain);
      expect(within(dialog).getByRole("alert")).toBeInTheDocument();
      expect(busy(tryAgain)).toBe(true);
      answer();
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
      fireEvent.click(tryAgain);
      const [credits, mana] = await rows(dialog);
      expect(credits).toBeDisabled();
      expect(mana).toBeChecked();
    });

    it("a balance read from before the 402 that answers late can't stop TRY AGAIN waiting", async () => {
      let first!: () => void;
      let answer!: () => void;
      let rereads = 0;
      const held = new Promise<void>((resolve) => (first = resolve));
      setup({ session: "web3", chainId: 137, extra: stale(new Promise<void>((resolve) => (answer = resolve)), held, () => rereads++) });
      const dialog = await open();
      await waitFor(async () => expect((await rows(dialog))[0]).toBeChecked());
      // The first read is still loading when the 402 answers. It answers with the old figure in the frame that shows TRY
      // AGAIN: after the 402 asked for the balance again, before the reload's effect aborts it (a MutationObserver runs
      // before that effect can).
      const seen: boolean[] = [];
      const observer = new MutationObserver(() => {
        const button = within(dialog).queryByRole("button", { name: "Try again" });
        if (!button) return;
        first();
        seen.push(busy(button));
      });
      observer.observe(dialog, { subtree: true, childList: true, attributes: true });
      const tryAgain = await shortAlert(dialog);
      // The read after the 402 starts in the reload's effect, after the old read has answered: every frame up to it.
      await waitFor(() => expect(rereads).toBe(1));
      observer.disconnect();
      expect(seen.length).toBeGreaterThan(0);
      expect(seen.every(Boolean)).toBe(true);
      expect(busy(tryAgain)).toBe(true);
      answer();
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
      fireEvent.click(tryAgain);
      const [credits, mana] = await rows(dialog);
      expect(credits).toBeDisabled();
      expect(mana).toBeChecked();
    });

    it("the balance failing to be read again: TRY AGAIN comes back, Credits isn't offered on the stale figure, and MANA pays", async () => {
      setup({ session: "web3", chainId: 1, extra: stale("fails") });
      const dialog = await open();
      await waitFor(async () => expect((await rows(dialog))[0]).toBeChecked());
      const tryAgain = await shortAlert(dialog);
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
      fireEvent.click(tryAgain);
      const [credits, mana] = await rows(dialog);
      expect(credits).toBeDisabled();
      expect(credits).not.toBeChecked();
      expect(credits).toHaveAccessibleDescription(/Balance couldn't be checked/);
      expect(mana).toBeChecked();
      expect(within(dialog).getByText(/Your Credits balance couldn't be checked\. Close this window and open it again to retry\./)).toBeInTheDocument();
      expect(within(dialog).getByRole("button", { name: "Buy" })).toBeEnabled();
      expect(within(dialog).queryByText(/My Credits Balance/)).toBeNull();
    });

    it("the balance failing to be read again with nothing else to pay: no BUY on the stale Credits figure", async () => {
      setup({ session: "web2", relayed: true, extra: stale("fails") });
      const dialog = await open();
      const tryAgain = await shortAlert(dialog);
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
      fireEvent.click(tryAgain);
      expect(await within(dialog).findByText("Your Credits balance couldn't be checked. Close this window and open it again to retry.")).toBeInTheDocument();
      expect(within(dialog).getByRole("button", { name: "Buy" })).toBeDisabled();
    });

    it("TRY AGAIN waits from its first frame even when the first balance read had failed", async () => {
      let answer!: () => void;
      let rereads = 0;
      setup({ session: "web3", chainId: 137, extra: stale(new Promise<void>((resolve) => (answer = resolve)), "fails", () => rereads++) });
      const dialog = await open();
      await waitFor(async () => expect((await rows(dialog))[0]).toBeChecked());
      // Every state TRY AGAIN shows before the balance answers, its first frame included (a MutationObserver runs before
      // the reload's effect can).
      const seen: boolean[] = [];
      const observer = new MutationObserver(() => {
        const button = within(dialog).queryByRole("button", { name: "Try again" });
        if (button) seen.push(busy(button));
      });
      observer.observe(dialog, { subtree: true, childList: true, attributes: true });
      const tryAgain = await shortAlert(dialog);
      // Every frame until the read after the 402 has started, which the reload's effect does.
      await waitFor(() => expect(rereads).toBe(1));
      observer.disconnect();
      expect(seen.length).toBeGreaterThan(0);
      expect(seen.every(Boolean)).toBe(true);
      answer();
      await waitFor(() => expect(busy(tryAgain)).toBe(false));
    });

    it("ending the session while TRY AGAIN waits closes the dialog: it is never left waiting for a balance nobody can read", async () => {
      const { signOut } = setup({ session: "web3", chainId: 137, extra: stale(new Promise<void>(() => {})) });
      const dialog = await open();
      await waitFor(async () => expect((await rows(dialog))[0]).toBeChecked());
      const tryAgain = await shortAlert(dialog);
      expect(busy(tryAgain)).toBe(true);
      signOut();
      await waitFor(() => expect(dialog.isConnected).toBe(false));
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    });

    it("TRY AGAIN offers BUY CREDITS when nothing else can pay", async () => {
      setup({ session: "web2", relayed: true, extra: stale() });
      const dialog = await open();
      await failOnce(dialog);
      expect(await within(dialog).findByRole("button", { name: "Buy Credits" })).toBeInTheDocument();
      expect(within(dialog).queryByRole("button", { name: "Buy" })).toBeNull();
    });
  });

  it("can't be closed while Completing: Escape and a press on the backdrop leave it open, and it shows no close button", async () => {
    // The authorization never answers, so the purchase stays on Completing.
    setup({ session: "web3", chainId: 137, extra: { ...creditRoute().extra, "POST /shop-api/v1/credit-authorizations": "pending" } });
    const dialog = await open();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    expect(await within(dialog).findByRole("progressbar", { name: "Purchase progress" })).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(dialog.isConnected).toBe(true);
    const outside = { clientX: -10, clientY: -10 };
    fireEvent.pointerDown(dialog, outside);
    fireEvent.click(dialog, outside);
    expect(dialog.isConnected).toBe(true);
    expect(within(dialog).getByRole("progressbar", { name: "Purchase progress" })).toBeInTheDocument();
  });

  it("shows NAME credits being closed with the reason, and offers a web3 buyer MANA", async () => {
    setup({ session: "web3", chainId: 137, extra: { "GET /shop-api/v1/names/credit-route": { status: 404, body: { error: "Name registration is not enabled", code: "NAMES_DISABLED" } } } });
    const dialog = await open();
    reenter(dialog, "Nacho");
    fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
    const alert = await within(dialog).findByRole("alert");
    expect(alert).toHaveTextContent("Registering a NAME with Credits is not available right now. Nothing was charged.");
    expect(dialog).toHaveAccessibleName("Something went wrong");
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    expect(dialog).toHaveAccessibleName("Buy NAME");
    const [credits, mana] = await rows(dialog);
    expect(credits).toBeDisabled();
    expect(mana).toBeChecked();
    expect(within(dialog).getByText(/You can still register it with MANA/)).toBeInTheDocument();
  });

  it("offers no Credits and MANA split: the credits node authorizes no part of a NAME", async () => {
    setup({ session: "web3", balanceCents: 3_000, polygonMana: 1_000n * MANA });
    const dialog = await open();
    const radios = await rows(dialog);
    await waitFor(() => expect(radios[0]).toBeDisabled());
    expect(radios).toHaveLength(2);
    expect(within(dialog).queryByRole("radio", { name: /Credits (and|\+) MANA/ })).toBeNull();
  });

  describe("moving the focus on every step change", () => {
    afterEach(() => vi.unstubAllGlobals());

    it("opens on the re-entry field, and on the title with a coarse pointer", async () => {
      setup({ session: "web3" });
      let dialog = await open();
      await waitFor(() => expect(field(dialog)).toHaveFocus());
      fireEvent.keyDown(dialog, { key: "Escape" });
      vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === "(pointer: coarse)", media: query, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {} }));
      fireEvent.click(screen.getByRole("button", { name: /^Claim/ }));
      dialog = await screen.findByRole("dialog", { name: "Buy NAME" });
      await waitFor(() => expect(title(dialog)).toHaveFocus());
    });

    it("Buy Credits: the selected pack once the packs show; Cancel: BUY CREDITS", async () => {
      setup({ session: "web3", balanceCents: 0, ethMana: 0n });
      const dialog = await open();
      const packs = await toPacks(dialog);
      await waitFor(() => expect(within(packs).getByRole("radio", { name: /500\s*Credits/ })).toHaveFocus());
      fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
      expect(within(dialog).getByRole("button", { name: "Buy Credits" })).toHaveFocus();
    });

    it("BUY: the status line; the purchase done: the title", async () => {
      let release = () => {};
      const held = new Promise<void>((r) => (release = r));
      const { route, extra } = creditRoute(async () => {
        await held;
        return route;
      });
      setup({ session: "web3", chainId: 137, extra });
      const dialog = await open();
      reenter(dialog, "Nacho");
      fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
      const status = await within(dialog).findByText("Completing transaction...");
      expect(status).toHaveFocus();
      expect(within(dialog).getByRole("progressbar", { name: "Purchase progress" })).toBeInTheDocument();
      expect(within(dialog).queryByRole("button", { name: "Close" })).toBeNull();
      release();
      await screen.findByRole("dialog", { name: "Purchase complete!" });
      expect(title(dialog)).toHaveFocus();
      expect(document.activeElement).not.toBe(document.body);
    });

    it("a focused SVG in the step keeps its focus when the phase changes, as a focused control there does", async () => {
      let release = () => {};
      const held = new Promise<void>((r) => (release = r));
      const { route, extra } = creditRoute(async () => {
        await held;
        return route;
      });
      setup({ session: "web3", chainId: 137, extra });
      const dialog = await open();
      reenter(dialog, "Nacho");
      const mark = focusableSvg(dialog.querySelector("[data-step]")!);
      mark.focus();
      fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
      expect(await within(dialog).findByText("Completing transaction...")).not.toHaveFocus();
      expect(mark).toHaveFocus();
      release();
      await screen.findByRole("dialog", { name: "Purchase complete!" });
    });

    it("an error: the title; TRY AGAIN: the re-entry field", async () => {
      setup({ session: "web3", chainId: 137, extra: { "GET /shop-api/v1/names/credit-route": { status: 404, body: { error: "Name registration is not enabled", code: "NAMES_DISABLED" } } } });
      const dialog = await open();
      reenter(dialog, "Nacho");
      fireEvent.click(within(dialog).getByRole("button", { name: "Buy" }));
      await within(dialog).findByRole("alert");
      expect(title(dialog)).toHaveFocus();
      fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
      expect(field(dialog)).toHaveFocus();
    });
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
    expect(within(card.closest("article")!).getByText("Decentraland Name")).toBeVisible();
    expect(within(card.closest("article")!).getByText("250")).toBeVisible();
    const q = new URL(client.requests[0]!.url).searchParams;
    expect([q.get("category"), q.get("isOnSale")]).toEqual(["ens", "true"]);
    expect(document.body.textContent).not.toMatch(/credit/i);
  });

  it("lists every NAME, on sale or not, once On Sale is switched off, and links the other categories", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": { body: { data: [nameResult("Nacho", { price: (250n * MANA).toString() })], total: 1 } } });
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    await screen.findByRole("link", { name: "Nacho.dcl.eth, 250 MANA" });
    const filters = screen.getByTestId("names-filters");
    expect(within(filters).getByRole("link", { name: "Wearables" })).toHaveAttribute("href", "/shop/items?category=wearable");
    expect(within(filters).getByRole("link", { name: "Lands" })).toHaveAttribute("href", "/shop/lands");
    const onSale = within(filters).getByRole("switch", { name: "Only NAMEs on sale" });
    expect(onSale).toBeChecked();
    fireEvent.click(onSale);
    await waitFor(() => expect(client.requests).toHaveLength(2));
    expect(new URL(client.requests[1]!.url).searchParams.get("isOnSale")).toBeNull();
  });

  it("says the index is catching up instead of an empty market, without the index's own message", async () => {
    const client = stubClient({ "GET /shop-api/v1/nfts": { status: 503, body: { error: "Service Unavailable", message: "read ran past its 10 s statement bound" } } });
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    expect(await screen.findByText("NAMEs on resale cannot be shown right now. This is a delay in our index, not an empty market.")).toBeInTheDocument();
    expect(document.body.textContent).not.toMatch(/statement bound/);
  });

  describe("while another search's NAMEs are kept", () => {
    const NACHO = nameResult("Nacho", { price: (5n * MANA).toString(), tokenId: "1" });
    const MOJO = nameResult("Mojo", { price: (6n * MANA).toString(), tokenId: "2" });
    const FOUND = nameResult("0123", { price: (7n * MANA).toString(), tokenId: "3" });
    type Answered = { status?: number; body: unknown };

    /** Every NAME at once; each search for "0123" takes the next answer in `searches`, held until it is released. */
    const browse = async (searches: ("held" | Answered)[]) => {
      const held: ((a: Answered) => void)[] = [];
      const client = stubClient({
        "GET /shop-api/v1/nfts": (_req, url) => {
          if (!url.searchParams.get("search")) return { body: { data: [NACHO, MOJO], total: 2 } };
          const next = searches.shift() ?? "held";
          return next === "held" ? new Promise<Answered>((resolve) => held.push(resolve)) : next;
        },
      });
      render(
        <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
          <NamesHub client={client} />
        </ShopHarness>,
      );
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      const user = userEvent.setup();
      await user.type(screen.getByRole("searchbox", { name: "Search NAMEs" }), "0123{Enter}");
      const release = async (a: Answered) => {
        await waitFor(() => expect(held.length).toBeGreaterThan(0));
        await act(async () => held.shift()!(a));
      };
      return { user, release };
    };
    const kept = () => screen.queryByRole("link", { name: /Nacho|Mojo/ });

    it("shows skeletons in their place while a new search loads, as many as were showing, then the new results", async () => {
      const { release } = await browse(["held"]);
      await waitFor(() => expect(screen.getAllByTestId("skeleton-card")).toHaveLength(2));
      expect(kept()).toBeNull();
      expect(screen.queryByTestId("names-grid")).toBeNull();
      expect(screen.getByTestId("browse-count-skeleton")).toBeInTheDocument();
      await release({ body: { data: [FOUND], total: 1 } });
      expect(await screen.findByRole("link", { name: "0123.dcl.eth, 7 MANA" })).toBeInTheDocument();
      expect(screen.queryByTestId("skeleton-card")).toBeNull();
      expect(kept()).toBeNull();
    });

    it("shows skeletons, not every NAME, when Try again follows a failed search", async () => {
      const { user, release } = await browse([{ status: 503, body: { error: "Service Unavailable", message: "read ran past its 10 s statement bound" } }, "held"]);
      await screen.findByText(/cannot be shown right now/);
      expect(kept()).toBeNull();
      await user.click(screen.getByRole("button", { name: "Try again" }));
      await waitFor(() => expect(screen.getAllByTestId("skeleton-card")).toHaveLength(2));
      expect(kept()).toBeNull();
      await release({ body: { data: [FOUND], total: 1 } });
      expect(await screen.findByRole("link", { name: "0123.dcl.eth, 7 MANA" })).toBeInTheDocument();
      expect(kept()).toBeNull();
    });
  });

  describe("when every NAME on resale fills more than a page", () => {
    const NACHO = nameResult("Nacho", { price: (5n * MANA).toString(), tokenId: "1" });
    const showMany = async (handle: (url: URL) => { status?: number; body: unknown } | Promise<{ status?: number; body: unknown }>) => {
      const client = stubClient({ "GET /shop-api/v1/nfts": (_req, url) => handle(url) });
      render(
        <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
          <NamesHub client={client} />
        </ShopHarness>,
      );
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      expect(screen.getByRole("navigation", { name: "NAMEs pages" })).toBeInTheDocument();
      return userEvent.setup();
    };

    it("draws no pager while a new search loads, since that search's count can be smaller", async () => {
      const held: ((a: { body: unknown }) => void)[] = [];
      const user = await showMany((url) =>
        url.searchParams.get("search") ? new Promise((resolve) => held.push(resolve)) : { body: { data: [NACHO], total: 30 } },
      );
      await user.type(screen.getByRole("searchbox", { name: "Search NAMEs" }), "0123{Enter}");
      await waitFor(() => expect(screen.getAllByTestId("skeleton-card")).toHaveLength(1));
      expect(screen.queryByRole("navigation", { name: "NAMEs pages" })).toBeNull();
      await waitFor(() => expect(held.length).toBeGreaterThan(0));
      await act(async () => held.shift()!({ body: { data: [nameResult("0123", { price: (7n * MANA).toString(), tokenId: "3" })], total: 1 } }));
      expect(await screen.findByRole("link", { name: "0123.dcl.eth, 7 MANA" })).toBeInTheDocument();
    });

    it("draws no pager under the error when the search whose NAMEs are kept fails to load again", async () => {
      let everyName = 0;
      const user = await showMany((url) => {
        if (url.searchParams.get("search")) return new Promise(() => undefined);
        everyName += 1;
        return everyName === 1 ? { body: { data: [NACHO], total: 30 } } : { status: 500, body: { error: "Internal Server Error" } };
      });
      await user.type(screen.getByRole("searchbox", { name: "Search NAMEs" }), "0123{Enter}");
      // Back to every NAME before "0123" answers: its NAMEs are still the kept ones, and reading them again fails.
      await user.click(await screen.findByRole("button", { name: "Remove “0123” filter" }));
      expect(await screen.findByText("The NAMEs on resale could not be loaded.")).toBeInTheDocument();
      expect(screen.queryByRole("navigation", { name: "NAMEs pages" })).toBeNull();
    });
  });

  it("keeps the pager, and the focus on the page pressed, while the next page loads", async () => {
    const PAGE_TWO = nameResult("Zeta", { price: (8n * MANA).toString(), tokenId: "9" });
    const held: ((a: { body: unknown }) => void)[] = [];
    const client = stubClient({
      "GET /shop-api/v1/nfts": (_req, url) =>
        url.searchParams.get("skip") === "0"
          ? { body: { data: [nameResult("Nacho", { price: (5n * MANA).toString(), tokenId: "1" })], total: 30 } }
          : new Promise<{ body: unknown }>((resolve) => held.push(resolve)),
    });
    render(
      <ShopHarness session="web3" path="/shop/names?section=resale" route="/shop/names">
        <NamesHub client={client} />
      </ShopHarness>,
    );
    await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
    const pager = screen.getByRole("navigation", { name: "NAMEs pages" });
    const user = userEvent.setup();
    await user.click(within(pager).getByRole("button", { name: "2" }));
    await waitFor(() => expect(screen.getAllByTestId("skeleton-card")).toHaveLength(1));
    expect(screen.getByRole("navigation", { name: "NAMEs pages" })).toBe(pager);
    expect(pager).toContainElement(document.activeElement as HTMLElement);
    await waitFor(() => expect(held.length).toBeGreaterThan(0));
    await act(async () => held.shift()!({ body: { data: [PAGE_TWO], total: 30 } }));
    expect(await screen.findByRole("link", { name: "Zeta.dcl.eth, 8 MANA" })).toBeInTheDocument();
    expect(screen.getByRole("navigation", { name: "NAMEs pages" })).toBe(pager);
  });

  describe("the NAME search, from an applied search in the URL", () => {
    const Search = () => <output data-testid="url">{useLocation().search}</output>;
    const browse = async () => {
      const client = stubClient({ "GET /shop-api/v1/nfts": { body: { data: [nameResult("Nacho", { price: (5n * MANA).toString() })], total: 1 } } });
      render(
        <ShopHarness session="web3" path="/shop/names?section=resale&search=nacho&page=2" route="/shop/names">
          <NamesHub client={client} />
          <Search />
        </ShopHarness>,
      );
      await screen.findByRole("link", { name: "Nacho.dcl.eth, 5 MANA" });
      const url = () => new URLSearchParams(screen.getByTestId("url").textContent ?? "");
      const field = screen.getByRole("searchbox", { name: "Search NAMEs" });
      return { client, url, field };
    };

    it("draws the search at Figma's lg on a desktop and md/mobile on a phone", async () => {
      const { field } = await browse();
      const box = field.closest("label")!.parentElement!;
      expect([box.getAttribute("data-size"), box.getAttribute("data-viewport")]).toEqual(["lg", "responsive"]);
    });

    it("keeps the applied search and its page when Escape is pressed in an edited box", async () => {
      const user = userEvent.setup();
      const { client, url, field } = await browse();
      const sent = client.requests.length;
      await user.clear(field);
      await user.type(field, "mojo{Escape}");
      expect([url().get("search"), url().get("page")]).toEqual(["nacho", "2"]);
      expect(client.requests).toHaveLength(sent);
    });

    it("applies the edited box on Enter, and drops the search from the URL on Clear", async () => {
      const user = userEvent.setup();
      const { url, field } = await browse();
      await user.clear(field);
      await user.type(field, " mojo {Enter}");
      await waitFor(() => expect(url().get("search")).toBe("mojo"));
      await user.click(screen.getByRole("button", { name: "Clear search" }));
      await waitFor(() => expect(url().get("search")).toBeNull());
      expect(field).toHaveValue("");
    });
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
