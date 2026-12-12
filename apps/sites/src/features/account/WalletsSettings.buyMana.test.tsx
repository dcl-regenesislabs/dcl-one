// @vitest-environment jsdom
import "../shop/test-setup";

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ShopClient } from "@shop/api/shop";

// The Wallets page with the real Buy MANA dialog: how a card's purchase and the page's notice share one order.
const clients = vi.hoisted(() => ({ signed: null as ShopClient | null }));
vi.mock("@/data/lib/auth/shop-client", () => ({ sitesShopClient: () => clients.signed }));
const api = vi.hoisted(() => ({ fetchManaBalance: vi.fn(), fetchManaTransfers: vi.fn(), ownWalletOf: vi.fn() }));
vi.mock("@/data/lib/account/wallet", async (original) => ({
  ...(await original<typeof import("@/data/lib/account/wallet")>()),
  fetchManaBalance: api.fetchManaBalance,
  fetchManaTransfers: api.fetchManaTransfers,
  ownWalletOf: api.ownWalletOf,
}));
vi.mock("../shop/mana/useBuyManaByCard", () => ({ useBuyManaByCard: () => "on" }));

import type { AuthIdentity } from "@/data/lib/auth/types";

import { advance, anotherTabWrites, fakeTimers, nodeOrder, transakNode, widgetSays } from "../shop/mana/buyManaTestkit";
import { pendingManaOrderKey, readPendingManaOrder, writePendingManaOrder, type PendingManaOrder } from "../shop/mana/pendingManaOrder";
import { WalletsSettings } from "./WalletsSettings";

const SIGNER = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const identity: AuthIdentity = {
  signer: SIGNER,
  ephemeral: { address: "0xeph", privateKey: "0x01" },
  expiration: "2999-01-01T00:00:00.000Z",
  authChain: [],
};

/** The dialog's pace and the notice's: far enough apart that a test can tell whose reads they are. */
const PACE = { dialogPollMs: 400, noticePollMs: 10 };

function show() {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const tree = (signer: string) => (
    <QueryClientProvider client={queryClient}>
      <WalletsSettings identity={{ ...identity, signer }} pace={PACE} />
    </QueryClientProvider>
  );
  const view = render(tree(SIGNER));
  /** Another wallet signs in. */
  const switchTo = (signer: string) => view.rerender(tree(signer));
  return { switchTo };
}

const record = (over: Partial<PendingManaOrder> = {}): PendingManaOrder => ({
  orderId: "o-1",
  network: "polygon",
  startedAt: Date.now() - 60_000,
  hint: null,
  ...over,
});
const notice = () => screen.queryByRole("note");

/** A card's Buy MANA opens the dialog, and Continue opens Transak's checkout. The click leaves focus where it was, as
 * in browsers that don't focus a clicked button: where focus returns is the page's to say. */
async function buyFromCard(name: string) {
  fireEvent.click(await screen.findByRole("button", { name }));
  fireEvent.click(await screen.findByRole("button", { name: "Continue to Transak" }));
  await screen.findByTitle("Transak checkout");
}

beforeEach(() => {
  fakeTimers();
  api.fetchManaBalance.mockResolvedValue("1000000000000000000");
});
afterEach(() => {
  localStorage.clear();
  vi.resetAllMocks();
});

describe("WalletsSettings buying MANA by card", () => {
  describe("when a card's dialog follows an order", () => {
    it("leaves the order to the dialog while it is open, and the order ends in that one dialog", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromCard("Buy Polygon MANA");
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      await advance(150);
      expect(node.reads("o-1")).toBe(1);
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
      expect(notice()).toBeNull();
      node.answer((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "polygon" }));
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      await advance(50);
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
      expect(notice()).toBeNull();
      // The order ended: both cards buy again, and focus goes back to the card that bought once the dialog closes.
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Buy Polygon MANA" }));
    });

    it("shows the notice above the cards once the dialog closes on an order on its way, focus on View status", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromCard("Buy Ethereum MANA");
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(notice()).toHaveTextContent("Your MANA is on its way. We'll notify you once it's available."));
      const viewStatus = screen.getByRole("button", { name: "View status" });
      await waitFor(() => expect(document.activeElement).toBe(viewStatus));
      // Above the cards: right after the panel's visually hidden heading and live region, which says it too.
      const [, live, first] = screen.getByRole("region", { name: "Wallets" }).children;
      expect(first).toBe(notice());
      expect(live).toHaveAttribute("aria-live", "polite");
      expect(live).toHaveTextContent("Your MANA is on its way. We'll notify you once it's available.");
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(2));
    });
  });

  describe("when a card's dialog goes away before following the order Transak created", () => {
    it("keeps the order: the notice follows it, focus on View status, and no card offers Buy MANA", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromCard("Buy Ethereum MANA");
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(readPendingManaOrder(SIGNER)).toEqual({ orderId: "o-1", network: "ethereum", startedAt: expect.any(Number), hint: "closed" });
      await waitFor(() => expect(notice()).toHaveTextContent("Your MANA is on its way."));
      await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "View status" })));
      expect(screen.queryByRole("button", { name: /^Buy .* MANA$/ })).toBeNull();
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(2));
    });

    it("drops it when the node says the buyer never paid, focus back on the card's Buy MANA", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" }));
      clients.signed = node.client;
      show();
      await buyFromCard("Buy Ethereum MANA");
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(readPendingManaOrder(SIGNER)).toBeNull());
      await waitFor(() => expect(notice()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Buy Ethereum MANA" })));
    });
  });

  describe("when another wallet signs in", () => {
    const OTHER = "0x00000000000000000000000000000000000000b2";

    it("closes the card's dialog that follows the first wallet's purchase, and the order stays that wallet's", async () => {
      const node = transakNode();
      clients.signed = node.client;
      const { switchTo } = show();
      await buyFromCard("Buy Polygon MANA");
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      switchTo(OTHER);
      expect(screen.queryByRole("dialog")).toBeNull();
      await advance(100);
      expect(readPendingManaOrder(OTHER)).toBeNull();
      expect(readPendingManaOrder(SIGNER)?.orderId).toBe("o-1");
      switchTo(SIGNER);
      await waitFor(() => expect(notice()).toHaveTextContent("Your MANA is on its way."));
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("closes View status's dialog, and the first wallet's order stays its own", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record());
      const { switchTo } = show();
      fireEvent.click(await screen.findByRole("button", { name: "View status" }));
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      switchTo(OTHER);
      expect(screen.queryByRole("dialog")).toBeNull();
      await advance(100);
      expect(readPendingManaOrder(OTHER)).toBeNull();
      expect(readPendingManaOrder(SIGNER)?.orderId).toBe("o-1");
      switchTo(SIGNER);
      await waitFor(() => expect(notice()).toHaveTextContent("Your MANA is on its way."));
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  describe("while an order is on its way", () => {
    it("offers no card a Buy MANA, so no second purchase starts", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record());
      show();
      await screen.findByRole("button", { name: "View status" });
      await waitFor(() => expect(api.fetchManaBalance).toHaveBeenCalledTimes(2));
      expect(screen.queryByRole("button", { name: /^Buy .* MANA$/ })).toBeNull();
      expect(screen.queryByRole("button", { name: "Continue to Transak" })).toBeNull();
      expect(node.widgets()).toBe(0);
    });

    it("leaves focus where it was when the notice goes while nothing on it was focused", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record());
      show();
      await screen.findByRole("button", { name: "View status" });
      expect(document.activeElement).toBe(document.body);
      // Another tab ends the order.
      anotherTabWrites(pendingManaOrderKey(SIGNER), null);
      await waitFor(() => expect(notice()).toBeNull());
      await screen.findByRole("button", { name: "Buy Polygon MANA" });
      await advance(PACE.noticePollMs * 5);
      expect(document.activeElement).toBe(document.body);
    });

    it("after an end in View status's dialog, returns focus to the Buy MANA of the network the MANA went to", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record({ network: "ethereum" }));
      show();
      fireEvent.click(await screen.findByRole("button", { name: "View status" }));
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      node.answer((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "polygon" }));
      await screen.findByRole("heading", { name: "You're all set!" });
      await waitFor(() => expect(notice()).toBeNull());
      expect(readPendingManaOrder(SIGNER)).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      // Transak opened on Ethereum; the dialog's own read says Polygon.
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Buy Polygon MANA" }));
    });

    it("opens the dialog on the order's end when the notice sees it, then returns focus to where the MANA went", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "polygon" }));
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record({ network: "ethereum" }));
      show();
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(notice()).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Buy Polygon MANA" }));
    });
  });

  describe("the panel's live region", () => {
    const ON_ITS_WAY = "Your MANA is on its way. We'll notify you once it's available.";
    const live = () => screen.getByRole("region", { name: "Wallets" }).querySelector(':scope > p[aria-live="polite"]');

    it("is on the panel, empty, while no order is on its way", async () => {
      clients.signed = transakNode().client;
      show();
      await screen.findByRole("button", { name: "Buy Polygon MANA" });
      expect(live()).toHaveTextContent(/^$/);
    });

    it("says an order found on load is on its way, and that it ended when another window ends it, as one element", async () => {
      clients.signed = transakNode().client;
      writePendingManaOrder(SIGNER, record());
      show();
      await waitFor(() => expect(live()).toHaveTextContent(ON_ITS_WAY));
      const region = live();
      // Another window ends the order.
      anotherTabWrites(pendingManaOrderKey(SIGNER), null);
      await waitFor(() => expect(notice()).toBeNull());
      expect(live()).toHaveTextContent("Your MANA order is no longer pending.");
      expect(live()).toBe(region);
    });

    it("says nothing of an end the notice's dialog opens on: the dialog says it", async () => {
      clients.signed = transakNode((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "polygon" })).client;
      writePendingManaOrder(SIGNER, record());
      show();
      await screen.findByRole("heading", { name: "You're all set!" });
      expect(live()).toHaveTextContent(/^$/);
    });

    it("says the order ended when this page's notice drops one never paid, with no dialog on it", async () => {
      clients.signed = transakNode((id) => nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" })).client;
      show();
      await buyFromCard("Buy Ethereum MANA");
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(readPendingManaOrder(SIGNER)).toBeNull());
      await waitFor(() => expect(live()).toHaveTextContent("Your MANA order is no longer pending."));
    });

    it("says a second order is on its way after the first ended in this page's dialog", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "polygon" }));
      clients.signed = node.client;
      writePendingManaOrder(SIGNER, record());
      show();
      await screen.findByRole("heading", { name: "You're all set!" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(live()).toHaveTextContent(/^$/);
      node.answer((id) => nodeOrder({ id, status: "PROCESSING" }));
      anotherTabWrites(pendingManaOrderKey(SIGNER), JSON.stringify({ v: 1, ...record({ orderId: "o-2" }) }));
      await waitFor(() => expect(live()).toHaveTextContent(ON_ITS_WAY));
    });

    it("says the order is on its way when another wallet with its own order on its way signs in", async () => {
      const other = "0x1111111111111111111111111111111111111111";
      clients.signed = transakNode().client;
      writePendingManaOrder(other, record({ orderId: "o-2" }));
      const { switchTo } = show();
      await screen.findByRole("button", { name: "Buy Polygon MANA" });
      expect(live()).toHaveTextContent(/^$/);
      switchTo(other);
      await waitFor(() => expect(notice()).toHaveTextContent("Your MANA is on its way."));
      expect(live()).toHaveTextContent(ON_ITS_WAY);
    });

    it("starts over unannounced when another wallet signs in", async () => {
      clients.signed = transakNode().client;
      writePendingManaOrder(SIGNER, record());
      const { switchTo } = show();
      await waitFor(() => expect(live()).toHaveTextContent(ON_ITS_WAY));
      switchTo("0x1111111111111111111111111111111111111111");
      await waitFor(() => expect(notice()).toBeNull());
      expect(live()).toHaveTextContent(/^$/);
    });
  });
});
