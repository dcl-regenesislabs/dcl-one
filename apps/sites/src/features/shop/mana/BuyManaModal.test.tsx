// @vitest-environment jsdom
import "../test-setup";

import { useState } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createShopClient, type ShopClient } from "@shop/api/shop";

const clients = vi.hoisted(() => ({ signed: null as ShopClient | null }));
vi.mock("@/data/lib/auth/shop-client", () => ({
  sitesShopClient: () => clients.signed,
}));

import BuyManaModal, { type BuyManaResume } from "./BuyManaModal";
import { advance, fakeTimers } from "./buyManaTestkit";
import { claimManaFollow, manaFollowerKey, readPendingManaOrder } from "./pendingManaOrder";

const ACCOUNT = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const WIDGET = "https://global-stg.transak.com/?sessionId=s-1";
const HASH = `0x${"ab".repeat(32)}`;

type Answer = { status: number; body: unknown };

/** The node's order read: Transak's order two envelopes down (`order` in services/catalyst/shop/src/market/transak.rs). */
const nodeOrder = (order: { id: string } & Record<string, unknown>) => ({ ok: true, data: { meta: { orderId: order.id }, data: order } });

/** A Shop client answering the Transak routes from `answers`, recording what it was sent. An order read waits on `gate`. */
function stub(answers: { widget?: Answer; orders?: Answer[]; gate?: () => Promise<void> }) {
  const sent: { path: string; body: unknown }[] = [];
  const orders = [...(answers.orders ?? [])];
  const client = createShopClient({
    base: "http://shop.test",
    mode: "canonical",
    signer: null,
    transport: async (request) => {
      const path = new URL(request.url).pathname;
      sent.push({ path, body: request.body ? JSON.parse(request.body) : null });
      const answer =
        path === "/shop-api/v1/transak/widget-url"
          ? answers.widget
          : path.startsWith("/shop-api/v1/transak/orders/")
            ? (orders.length > 1 ? orders.shift() : orders[0])
            : undefined;
      if (!answer) throw new Error(`Unexpected request: ${path}`);
      if (path.startsWith("/shop-api/v1/transak/orders/")) await answers.gate?.();
      // Status 0: the request never reached the node.
      if (answer.status === 0) throw new TypeError("Failed to fetch");
      return { status: answer.status, body: JSON.stringify(answer.body) };
    },
  });
  return { client, sent };
}

const opened = (answers: { orders?: Answer[]; gate?: () => Promise<void> } = {}) => stub({ widget: { status: 200, body: { ok: true, data: WIDGET } }, ...answers });
const reads = (sent: { path: string }[], id: string) => sent.filter((r) => r.path === `/shop-api/v1/transak/orders/${id}`);

function show(props: { network?: "ethereum" | "polygon"; onClose?: () => void; onViewBalance?: () => void; followMs?: number; pollMs?: number } = {}) {
  const queryClient = new QueryClient();
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");
  render(
    <QueryClientProvider client={queryClient}>
      <BuyManaModal
        account={ACCOUNT}
        network={props.network ?? "polygon"}
        pollMs={props.pollMs ?? 10}
        followMs={props.followMs}
        onClose={props.onClose ?? (() => undefined)}
        onViewBalance={props.onViewBalance}
      />
    </QueryClientProvider>,
  );
  return { invalidate };
}

/** A message from the widget's frame, as the Transak SDK reads it. */
function widgetSays(event_id: string, data?: unknown, over: { origin?: string; source?: Window | null } = {}) {
  const frame = screen.getByTitle("Transak checkout") as HTMLIFrameElement;
  act(() => {
    window.dispatchEvent(new MessageEvent("message", { data: { event_id, data }, origin: over.origin ?? new URL(WIDGET).origin, source: over.source === undefined ? frame.contentWindow : over.source }));
  });
}

/** From the introduction, Continue to Transak opens its checkout. */
async function openWidget() {
  fireEvent.click(screen.getByRole("button", { name: "Continue to Transak" }));
  await screen.findByTitle("Transak checkout");
}

afterEach(() => {
  localStorage.clear();
});

describe("BuyManaModal", () => {
  describe("when it opens", () => {
    it("introduces buying MANA, then opens Transak on the entry's network with no amount, which Transak asks for", async () => {
      const { client, sent } = opened();
      clients.signed = client;
      show({ network: "ethereum" });
      expect(screen.getByRole("heading", { name: "Buy MANA" })).toBeInTheDocument();
      expect(screen.getByText("Buy with a credit or debit card")).toBeInTheDocument();
      expect(sent).toEqual([]);
      await openWidget();
      expect(screen.getByTitle("Transak checkout")).toHaveAttribute("src", WIDGET);
      expect(sent).toEqual([{ path: "/shop-api/v1/transak/widget-url", body: { walletAddress: ACCOUNT, defaultNetwork: "ethereum", productsAvailed: "BUY" } }]);
    });

    it("says card purchases are off when the node answers 503, and keeps Continue to try again", async () => {
      const { client } = stub({ widget: { status: 503, body: { error: "Service Unavailable", source: "transak" } } });
      clients.signed = client;
      show();
      fireEvent.click(screen.getByRole("button", { name: "Continue to Transak" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Card purchases aren't available right now.");
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeEnabled();
    });

    it("says Transak couldn't open on any other failure", async () => {
      const { client } = stub({ widget: { status: 500, body: { error: "Error getting widget, status: 502" } } });
      clients.signed = client;
      show();
      fireEvent.click(screen.getByRole("button", { name: "Continue to Transak" }));
      expect(await screen.findByRole("alert")).toHaveTextContent("Transak couldn't open its checkout. Try again in a moment.");
    });
  });

  describe("when the widget reports an order", () => {
    beforeEach(fakeTimers);

    it("follows a paid order to its delivery with the node's amount, then refreshes the balances that show it", async () => {
      const { client, sent } = opened({
        orders: [
          { status: 200, body: nodeOrder({ id: "o-1", status: "PROCESSING", cryptoAmount: 512.5, network: "polygon" }) },
          { status: 200, body: nodeOrder({ id: "o-1", status: "COMPLETED", transactionHash: HASH, cryptoAmount: 512.5, network: "polygon" }) },
        ],
      });
      clients.signed = client;
      const { invalidate } = show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER", network: "polygon" });
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(screen.getByText("+512.5")).toBeInTheDocument();
      expect(reads(sent, "o-1")).toHaveLength(2);
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["shop-mana-balance"] });
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "polygon"] });
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-transfers", "polygon"] });
    });

    it("shows the amount the node's read says, never the one the widget posted", async () => {
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-2", status: "PROCESSING", cryptoAmount: 512.5 }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-2", status: "PROCESSING", cryptoAmount: 999 });
      expect(await screen.findByText("512.5")).toBeInTheDocument();
      expect(screen.queryByText("999")).toBeNull();
    });

    it("keeps the transaction link disabled until a read carries the hash, then links it", async () => {
      const { client } = opened({
        orders: [
          { status: 200, body: nodeOrder({ id: "o-3", status: "PROCESSING" }) },
          { status: 200, body: nodeOrder({ id: "o-3", status: "PENDING_DELIVERY_FROM_TRANSAK", transactionHash: HASH, network: "polygon" }) },
        ],
      });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-3", status: "PROCESSING" });
      expect(await screen.findByRole("button", { name: "View transaction details" })).toBeDisabled();
      const link = await screen.findByRole("link", { name: "View transaction details" });
      expect(link.getAttribute("href")).toMatch(new RegExp(`polygonscan\\.com/tx/${HASH}$`));
    });

    it("trusts the node's network over the one Transak was opened with, for the explorer and the balances", async () => {
      const { client } = opened({
        orders: [{ status: 200, body: nodeOrder({ id: "o-4", status: "COMPLETED", transactionHash: HASH, cryptoAmount: 40, network: "polygon" }) }],
      });
      clients.signed = client;
      const { invalidate } = show({ network: "ethereum" });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-4", status: "PROCESSING", network: "ethereum" });
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "polygon"] });
      expect(invalidate).not.toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "ethereum"] });
    });

    it("lets the node's read end an order the widget says failed, and offers to try again", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-5", status: "FAILED", errorMessage: "Card declined" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { id: "o-5", status: "FAILED" });
      expect(await screen.findByRole("heading", { name: "The payment didn't go through" })).toBeInTheDocument();
      expect(screen.getByText("Card declined")).toBeInTheDocument();
      expect(reads(sent, "o-5")).toHaveLength(1);
      fireEvent.click(screen.getByRole("button", { name: "Try again" }));
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeInTheDocument();
    });

    it("follows an order the widget says failed when the node still processes it", async () => {
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-6", status: "PROCESSING" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { id: "o-6", status: "FAILED" });
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
    });

    it("ends a cancelled order the node still says awaits payment as cancelled after one read, and offers to try again", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-6c", status: "AWAITING_PAYMENT_FROM_USER" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CANCELLED", { id: "o-6c", status: "CANCELLED" });
      expect(await screen.findByRole("heading", { name: "The purchase was cancelled" })).toBeInTheDocument();
      expect(screen.queryByRole("heading", { name: "Your MANA is on its way!" })).toBeNull();
      await advance(50);
      expect(reads(sent, "o-6c")).toHaveLength(1);
      fireEvent.click(screen.getByRole("button", { name: "Try again" }));
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeInTheDocument();
    });

    it("ends a failed order the node still says awaits payment as failed after one read, and offers to try again", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-6f", status: "AWAITING_PAYMENT_FROM_USER" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { id: "o-6f", status: "FAILED" });
      expect(await screen.findByRole("heading", { name: "The payment didn't go through" })).toBeInTheDocument();
      await advance(50);
      expect(reads(sent, "o-6f")).toHaveLength(1);
      fireEvent.click(screen.getByRole("button", { name: "Try again" }));
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeInTheDocument();
    });

    it("keeps following an order the widget says was paid while the node's read still awaits payment", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-6s", status: "AWAITING_PAYMENT_FROM_USER" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-6s", status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      await waitFor(() => expect(reads(sent, "o-6s").length).toBeGreaterThan(1));
      expect(screen.getByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    });

    it("shows a failure for an order the widget never named, which can't be read", async () => {
      const { client, sent } = opened();
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { status: "FAILED" });
      expect(await screen.findByRole("heading", { name: "The payment didn't go through" })).toBeInTheDocument();
      expect(sent.some((r) => r.path.startsWith("/shop-api/v1/transak/orders/"))).toBe(false);
    });

    it("says it can't follow a payment for an order the widget never named, instead of spinning", async () => {
      const { client } = opened();
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
    });

    it("hears only the widget's own frame and origin", async () => {
      const { client } = opened();
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { status: "FAILED" }, { origin: "https://evil.test" });
      widgetSays("TRANSAK_ORDER_FAILED", { status: "FAILED" }, { source: window });
      expect(screen.getByTitle("Transak checkout")).toBeInTheDocument();
    });

    it("sends the buyer to the balance from You're all set!", async () => {
      const onViewBalance = vi.fn();
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-7", status: "COMPLETED", cryptoAmount: 10 }) }] });
      clients.signed = client;
      show({ onViewBalance });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-7", status: "PROCESSING" });
      fireEvent.click(await screen.findByRole("button", { name: "View balance" }));
      expect(onViewBalance).toHaveBeenCalledTimes(1);
    });
  });

  describe("when it follows an order", () => {
    beforeEach(fakeTimers);

    it("stops on an order the node won't read, says the MANA still arrives, and offers no second purchase", async () => {
      const { client, sent } = opened({ orders: [{ status: 401, body: { error: "Unauthorized" } }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-8", status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
      await advance(50);
      expect(reads(sent, "o-8")).toHaveLength(1);
    });

    it("keeps following through a server failure, reading again later", async () => {
      const { client, sent } = opened({
        orders: [
          { status: 503, body: { error: "Service Unavailable" } },
          { status: 200, body: nodeOrder({ id: "o-9", status: "COMPLETED", transactionHash: HASH }) },
        ],
      });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-9", status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(reads(sent, "o-9")).toHaveLength(2);
    });

    it("acts on an end it read after another window's notice took its lease meanwhile, taking the lease back", async () => {
      let release: () => void = () => undefined;
      const gate = new Promise<void>((resolve) => (release = resolve));
      const { client, sent } = opened({
        orders: [{ status: 200, body: nodeOrder({ id: "o-15", status: "COMPLETED", transactionHash: HASH, cryptoAmount: 40 }) }],
        gate: () => gate,
      });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-15", status: "PROCESSING" });
      await waitFor(() => expect(reads(sent, "o-15")).toHaveLength(1));
      // The read outlasted the dialog's lease, and another window's notice took it.
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-15", tab: "another-window", by: "notice", until: Date.now() + 60_000 }));
      release();
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(reads(sent, "o-15")).toHaveLength(1);
      expect(JSON.parse(localStorage.getItem(manaFollowerKey(ACCOUNT)) ?? "null")?.tab).not.toBe("another-window");
    });

    it("keeps other windows' notices off the order through a slow read and the longest backoff wait after it", async () => {
      const failure = { status: 503, body: { error: "Service Unavailable" } };
      let read = 0;
      const { client, sent } = opened({
        orders: [failure, failure, failure, failure, { status: 200, body: nodeOrder({ id: "o-16", status: "COMPLETED", transactionHash: HASH }) }],
        // The fourth read takes 5 s.
        gate: () => (++read === 4 ? new Promise<void>((resolve) => setTimeout(resolve, 5_000)) : Promise.resolve()),
      });
      clients.signed = client;
      show({ pollMs: 1_000 });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-16", status: "PROCESSING" });
      await waitFor(() => expect(reads(sent, "o-16")).toHaveLength(1));
      await advance(2_000);
      await advance(4_000);
      await advance(8_000);
      expect(reads(sent, "o-16")).toHaveLength(4);
      // That read fails at 19 s and the next waits 12 polls, to 31 s. Its claim at 14 s held to 27 s: past that, only
      // the renewal as it scheduled the wait keeps another window's notice off.
      await advance(5_000);
      await advance(10_000);
      expect(claimManaFollow(ACCOUNT, "o-16", "notice", 1_000, { tab: "another-window" })).toBe(false);
      await advance(3_000);
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(reads(sent, "o-16")).toHaveLength(5);
    });

    it("keeps other windows' notices off through a read that hangs for as long as its longest backoff, and not past it", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-17", status: "PROCESSING" }) }], gate: () => new Promise<void>(() => undefined) });
      clients.signed = client;
      show({ pollMs: 1_000 });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-17", status: "PROCESSING" });
      await waitFor(() => expect(reads(sent, "o-17")).toHaveLength(1));
      // 13 polls: the claim outlasts a node read slowed by Transak, so no notice announces an end this dialog shows too.
      await advance(12_000);
      expect(claimManaFollow(ACCOUNT, "o-17", "notice", 1_000, { tab: "another-window" })).toBe(false);
      await advance(1_500);
      expect(claimManaFollow(ACCOUNT, "o-17", "notice", 1_000, { tab: "another-window" })).toBe(true);
    });

    it("stops checking an order still on its way once it has followed it long enough", async () => {
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-10", status: "PROCESSING", network: "polygon" }) }] });
      clients.signed = client;
      show({ followMs: 5 });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-10", status: "PROCESSING" });
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      await advance(50);
      expect(reads(sent, "o-10")).toHaveLength(1);
    });
  });

  describe("when the widget closes", () => {
    beforeEach(fakeTimers);

    it("closes the dialog when no order was made, as the old marketplace did", async () => {
      const onClose = vi.fn();
      const { client } = opened();
      clients.signed = client;
      show({ onClose });
      await openWidget();
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(onClose).toHaveBeenCalledTimes(1);
    });

    it("checks the order with the node, showing no chooser, and closes when it still awaits payment", async () => {
      const onClose = vi.fn();
      const { client, sent } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-11", status: "AWAITING_PAYMENT_FROM_USER" }) }] });
      clients.signed = client;
      show({ onClose });
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-11", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(screen.getByRole("progressbar", { name: "Checking your order" })).toBeInTheDocument();
      expect(screen.queryByRole("radio")).toBeNull();
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      expect(reads(sent, "o-11")).toHaveLength(1);
      expect(screen.queryByRole("radio")).toBeNull();
    });

    it("follows an order the buyer paid when the widget closes before reporting the payment", async () => {
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-12", status: "PROCESSING" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-12", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
    });

    it("shows the delivery when the read on close finds the order already completed", async () => {
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-13", status: "COMPLETED", transactionHash: HASH, cryptoAmount: 40 }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-13", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
    });

    it.each([
      ["fails", { status: 503, body: { error: "Service Unavailable" } }],
      ["never reaches the node", { status: 0, body: null }],
    ])("follows the order when the read on close %s, never offering Continue", async (_case, failure) => {
      const { client } = opened({ orders: [failure, { status: 200, body: nodeOrder({ id: "o-14", status: "PROCESSING" }) }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-14", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Continue to Transak" })).toBeNull();
    });

    it("stops checking, never offering Continue, when the node doesn't know the order on close", async () => {
      const { client } = opened({ orders: [{ status: 404, body: { error: "Not Found" } }] });
      clients.signed = client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-15", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Continue to Transak" })).toBeNull();
    });

    it("ignores the read of a dialog closed while it ran, so it can't close a dialog opened since", async () => {
      // The node's answer to the close check is held until the test releases it.
      let release: (answer: Answer) => void = () => undefined;
      const held = new Promise<Answer>((resolve) => {
        release = resolve;
      });
      clients.signed = createShopClient({
        base: "http://shop.test",
        mode: "canonical",
        signer: null,
        transport: async (request) => {
          const path = new URL(request.url).pathname;
          if (path === "/shop-api/v1/transak/widget-url") return { status: 200, body: JSON.stringify({ ok: true, data: WIDGET }) };
          if (path.startsWith("/shop-api/v1/transak/orders/")) {
            const answer = await held;
            return { status: answer.status, body: JSON.stringify(answer.body) };
          }
          throw new Error(`Unexpected request: ${path}`);
        },
      });
      // The entries' shape: the dialog is mounted only while it is open, and its close is the entry's own state.
      const closes = vi.fn();
      function Entry() {
        const [open, setOpen] = useState(true);
        const [round, setRound] = useState(1);
        const close = () => {
          closes();
          setOpen(false);
        };
        return (
          <>
            <button onClick={() => (setRound((n) => n + 1), setOpen(true))}>Buy MANA again</button>
            {open ? <BuyManaModal key={round} account={ACCOUNT} network="polygon" pollMs={10} onClose={close} /> : null}
          </>
        );
      }
      render(
        <QueryClientProvider client={new QueryClient()}>
          <Entry />
        </QueryClientProvider>,
      );
      await openWidget();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-16", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      expect(screen.getByRole("progressbar", { name: "Checking your order" })).toBeInTheDocument();
      // The buyer closes the dialog while the check runs, then opens Buy MANA again.
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(closes).toHaveBeenCalledTimes(1);
      fireEvent.click(screen.getByRole("button", { name: "Buy MANA again" }));
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeInTheDocument();
      // The old check answers "no purchase": the new dialog stays open.
      release({ status: 200, body: nodeOrder({ id: "o-16", status: "AWAITING_PAYMENT_FROM_USER" }) });
      await advance(20);
      expect(closes).toHaveBeenCalledTimes(1);
      expect(screen.getByRole("button", { name: "Continue to Transak" })).toBeInTheDocument();
    });
  });

  describe("when it keeps the order for the page", () => {
    it("keeps the order from the moment it follows it, with the network it opened on, and forgets it when it ends", async () => {
      const { client } = opened({
        orders: [
          { status: 200, body: nodeOrder({ id: "o-20", status: "PROCESSING" }) },
          { status: 200, body: nodeOrder({ id: "o-20", status: "PROCESSING" }) },
          { status: 200, body: nodeOrder({ id: "o-20", status: "COMPLETED", cryptoAmount: 10 }) },
        ],
      });
      clients.signed = client;
      show({ network: "ethereum" });
      await openWidget();
      const before = Date.now();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-20", status: "PROCESSING" });
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)).not.toBeNull());
      const kept = readPendingManaOrder(ACCOUNT.toUpperCase().replace("0X", "0x"))!;
      expect(kept).toMatchObject({ orderId: "o-20", network: "ethereum", hint: null });
      expect(kept.startedAt).toBeGreaterThanOrEqual(before);
      await screen.findByRole("heading", { name: "You're all set!" });
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });

    it("keeps the widget's failure with the order, so whoever reads it next ends it the same way", async () => {
      // The first read never reaches the node, so the dialog is still on its way when the buyer closes it.
      const { client } = opened({ orders: [{ status: 0, body: null }] });
      clients.signed = client;
      const onClose = vi.fn();
      const view = render(
        <QueryClientProvider client={new QueryClient()}>
          <BuyManaModal account={ACCOUNT} network="polygon" pollMs={10_000} onClose={onClose} />
        </QueryClientProvider>,
      );
      await openWidget();
      widgetSays("TRANSAK_ORDER_FAILED", { id: "o-21", status: "AWAITING_PAYMENT_FROM_USER" });
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)).toMatchObject({ orderId: "o-21", hint: "failed" }));
      view.unmount();
      // A plain close hands the order over: it stays kept.
      expect(readPendingManaOrder(ACCOUNT)).toMatchObject({ orderId: "o-21", hint: "failed" });
    });

    it("forgets the order when the node refuses to read it", async () => {
      const refused = opened({ orders: [{ status: 404, body: { error: "Not Found" } }] });
      clients.signed = refused.client;
      show();
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-22", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "We stopped checking this order" });
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });

    it("forgets the order when its window passes", async () => {
      const { client } = opened({ orders: [{ status: 200, body: nodeOrder({ id: "o-23", status: "PROCESSING" }) }] });
      clients.signed = client;
      show({ followMs: 5 });
      await openWidget();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-23", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "We stopped checking this order" });
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });
  });

  describe("when it resumes an order", () => {
    beforeEach(fakeTimers);

    const resumed = (resume: BuyManaResume, followMs?: number) =>
      render(
        <QueryClientProvider client={new QueryClient()}>
          <BuyManaModal account={ACCOUNT} network={resume.network} resume={resume} pollMs={10} followMs={followMs} onClose={() => undefined} />
        </QueryClientProvider>,
      );

    it("opens on the order's status with no introduction or widget, and follows it only to the end of its own window", async () => {
      const { client, sent } = stub({ orders: [{ status: 200, body: nodeOrder({ id: "o-24", status: "PROCESSING" }) }] });
      clients.signed = client;
      // Started a full window ago: the window has passed, so one read decides and nothing restarts it.
      resumed({ orderId: "o-24", network: "polygon", startedAt: Date.now() - 1_000, hint: null }, 1_000);
      expect(screen.getByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Continue to Transak" })).toBeNull();
      await screen.findByRole("heading", { name: "We stopped checking this order" });
      await advance(50);
      expect(reads(sent, "o-24")).toHaveLength(1);
      expect(sent.filter((r) => r.path === "/shop-api/v1/transak/widget-url")).toEqual([]);
    });

    it("ends a resumed order the widget said failed, when the node still awaits its payment", async () => {
      const { client } = stub({ orders: [{ status: 200, body: nodeOrder({ id: "o-25", status: "AWAITING_PAYMENT_FROM_USER" }) }] });
      clients.signed = client;
      resumed({ orderId: "o-25", network: "polygon", startedAt: Date.now(), hint: "failed" });
      expect(await screen.findByRole("heading", { name: "The payment didn't go through" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
    });

    it("shows an end it was handed, reading nothing", async () => {
      const { client, sent } = stub({});
      clients.signed = client;
      resumed({
        orderId: "o-26",
        network: "polygon",
        startedAt: Date.now(),
        hint: null,
        end: { outcome: "completed", read: { cryptoAmount: 75, network: "polygon" }, reason: null },
      });
      expect(screen.getByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(screen.getByText("+75")).toBeInTheDocument();
      await advance(30);
      expect(sent).toEqual([]);
    });
  });
});
