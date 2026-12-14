// @vitest-environment jsdom
import "../test-setup";

import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ShopClient } from "@shop/api/shop";
import { TRANSAK_FOLLOW_MS } from "@shop/checkout/lib/transak";

const clients = vi.hoisted(() => ({ signed: null as ShopClient | null }));
vi.mock("@/data/lib/auth/shop-client", () => ({ sitesShopClient: () => clients.signed }));
const wallet = vi.hoisted(() => ({ account: null as string | null }));
vi.mock("@dcl/one-ui/apps/shop/wallet-account", async (original) => ({
  ...(await original<typeof import("@dcl/one-ui/apps/shop/wallet-account")>()),
  useShopWallet: () => ({ account: wallet.account }),
}));
vi.mock("../mana/useBuyManaByCard", () => ({ useBuyManaByCard: () => "on" }));

import { advance, anotherTabWrites, fakeTimers, nodeOrder, setVisibility, transakNode, widgetSays, type Answer } from "../mana/buyManaTestkit";
import {
  claimManaFollow,
  manaFollowerKey,
  pendingManaOrderKey,
  readPendingManaOrder,
  writePendingManaOrder,
  type PendingManaOrder,
} from "../mana/pendingManaOrder";
import LandManaNotice from "./LandManaNotice";

const ACCOUNT = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const CHECKSUMMED = "0x4E9c4a2502FDF71e93ed8eD6ca9DDBd891d6F295";

/** The dialog's pace and the notice's: far enough apart that a test can tell whose reads they are. */
const PACE = { dialogPollMs: 400, noticePollMs: 10 };

function show(account: string = ACCOUNT, pace: { dialogPollMs?: number; noticePollMs?: number; followMs?: number } = PACE) {
  wallet.account = account;
  const queryClient = new QueryClient();
  const invalidate = vi.spyOn(queryClient, "invalidateQueries");
  const tree = () => (
    <MemoryRouter>
      <QueryClientProvider client={queryClient}>
        <LandManaNotice pace={pace} />
      </QueryClientProvider>
    </MemoryRouter>
  );
  const view = render(tree());
  /** The connected account changes to `next` (null: signed out). */
  const switchTo = (next: string | null) => {
    wallet.account = next;
    view.rerender(tree());
  };
  return { invalidate, switchTo, unmount: view.unmount };
}

const notice = () => screen.getByRole("note");
const words = () => notice().querySelector("p")!;
const record = (over: Partial<PendingManaOrder> = {}): PendingManaOrder => ({
  orderId: "o-1",
  network: "ethereum",
  startedAt: Date.now() - 60_000,
  hint: null,
  ...over,
});

/** From the default notice, Buy MANA opens the dialog and Continue opens Transak's checkout. The click leaves focus
 * where it was, as in browsers that don't focus a clicked button: where focus returns is the notice's to say. */
async function buyFromNotice() {
  fireEvent.click(screen.getByRole("button", { name: "Buy MANA" }));
  fireEvent.click(await screen.findByRole("button", { name: "Continue to Transak" }));
  await screen.findByTitle("Transak checkout");
}

beforeEach(fakeTimers);
afterEach(() => {
  localStorage.clear();
  setVisibility(null);
  wallet.account = null;
});

describe("LandManaNotice", () => {
  describe("when its own dialog follows an order", () => {
    it("leaves the order to the dialog while it is open, and the order ends in that one dialog", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1"));
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      // The notice's pace would have read it many times by now: only the dialog reads, and the notice stays default.
      await advance(150);
      expect(node.reads("o-1")).toBe(1);
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      node.answer((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40, network: "ethereum" }));
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      await advance(50);
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
    });

    it("says the MANA is on its way once the dialog closes on it, in the same words region, focus on View status", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      const region = words();
      const action = screen.getByRole("button", { name: "Buy MANA" });
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way. We'll notify you once it's available."));
      expect(words()).toBe(region);
      expect(region).toHaveAttribute("aria-live", "polite");
      const viewStatus = screen.getByRole("button", { name: "View status" });
      expect(viewStatus).toBe(action);
      expect(document.activeElement).toBe(viewStatus);
      // The spinner is decorative: the words say it.
      expect(within(notice()).getByRole("progressbar", { hidden: true })).toBeInTheDocument();
      expect(screen.queryByRole("dialog")).toBeNull();
      // The notice follows it now.
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(2));
    });

    it("opens View status on the order beside the notice, and an end in that dialog brings Buy MANA back, focused", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      const region = words();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(1));
      fireEvent.click(screen.getByRole("button", { name: "View status" }));
      expect(await screen.findByRole("heading", { name: "Your MANA is on its way!" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Continue to Transak" })).toBeNull();
      // Beside the notice, not inside its note.
      const dialog = screen.getByRole("dialog");
      expect(dialog.closest('[role="note"]')).toBeNull();
      // The dialog follows it now, at its own pace: the notice reads nothing more.
      const atOpen = node.reads("o-1");
      await advance(150);
      expect(node.reads("o-1")).toBeLessThanOrEqual(atOpen + 1);
      node.answer((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 40 }));
      await screen.findByRole("heading", { name: "You're all set!" });
      await waitFor(() => expect(words()).toHaveTextContent("LAND purchases require MANA."));
      expect(words()).toBe(region);
      // The same dialog, through the notice's change of state.
      expect(screen.getByRole("dialog")).toBe(dialog);
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(document.activeElement).toBe(screen.getByRole("button", { name: "Buy MANA" }));
    });
  });

  describe("when its dialog goes away before following the order Transak created", () => {
    it("keeps the order and follows it, when the dialog's X closes it", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)).toEqual({ orderId: "o-1", network: "ethereum", startedAt: expect.any(Number), hint: "closed" });
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(2));
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
    });

    it("keeps it when the dialog closes while it checks the order the widget closed on", async () => {
      let release = () => undefined as void;
      const held = new Promise<void>((resolve) => {
        release = resolve;
      });
      const node = transakNode(async (id) => {
        await held;
        return nodeOrder({ id, status: "PROCESSING" });
      });
      clients.signed = node.client;
      show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      widgetSays("TRANSAK_WIDGET_CLOSE");
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      expect(screen.queryByTitle("Transak checkout")).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
      release();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
    });

    it("settles it on a page loaded after the close: never paid, it's dropped with no notice", async () => {
      // The read the first page starts never answers: the page unloads before it does.
      const node = transakNode(() => new Promise<never>(() => undefined));
      clients.signed = node.client;
      const first = show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      expect(readPendingManaOrder(ACCOUNT)?.hint).toBe("closed");
      first.unmount();
      node.answer((id) => nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" }));
      show();
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)).toBeNull());
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("follows it on a page loaded after the close, when the node says it's being paid", async () => {
      const node = transakNode(() => new Promise<never>(() => undefined));
      clients.signed = node.client;
      const first = show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      first.unmount();
      node.answer((id) => nodeOrder({ id, status: "PROCESSING" }));
      show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(3));
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
    });

    it("closes View status's dialog on such an order the node says was never paid, and forgets it", async () => {
      let first = true;
      // The notice's first read never answers, so View status opens before the order is settled.
      const node = transakNode((id) => {
        if (first) {
          first = false;
          return new Promise<never>(() => undefined);
        }
        return nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" });
      });
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record({ hint: "closed", startedAt: Date.now() }));
      show();
      fireEvent.click(await screen.findByRole("button", { name: "View status" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      // Forgotten by the dialog as it closes, so the notice has nothing left to read: its own first read (never
      // answered) and the dialog's one are all.
      await advance(PACE.noticePollMs * 10);
      expect(node.reads("o-1")).toBe(2);
    });

    it("drops it when the node says the buyer never paid", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" }));
      clients.signed = node.client;
      show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)).toBeNull());
      await waitFor(() => expect(words()).toHaveTextContent("LAND purchases require MANA."));
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("keeps nothing when the dialog closes before Transak names an order", async () => {
      const node = transakNode();
      clients.signed = node.client;
      show();
      await buyFromNotice();
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await advance(100);
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      expect(node.reads("o-1")).toBe(0);
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
    });
  });

  describe("when another wallet connects", () => {
    const OTHER = "0x00000000000000000000000000000000000000b2";

    it("closes View status's dialog, and the first wallet's order stays its own", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      const { switchTo } = show();
      fireEvent.click(await screen.findByRole("button", { name: "View status" }));
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      switchTo(OTHER);
      expect(screen.queryByRole("dialog")).toBeNull();
      await advance(100);
      expect(readPendingManaOrder(OTHER)).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      // Back on the first wallet: its notice, and no dialog reopened behind the switch.
      switchTo(ACCOUNT);
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      expect(screen.queryByRole("dialog")).toBeNull();
    });

    it("keeps the order the first wallet's widget created under that wallet, and follows it when it comes back", async () => {
      const node = transakNode();
      clients.signed = node.client;
      const { switchTo } = show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_CREATED", { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER" });
      switchTo(OTHER);
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)).toEqual({ orderId: "o-1", network: "ethereum", startedAt: expect.any(Number), hint: "closed" });
      await advance(100);
      expect(readPendingManaOrder(OTHER)).toBeNull();
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      expect(node.reads("o-1")).toBe(0);
      switchTo(ACCOUNT);
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
    });

    it("closes the dialog that follows the first wallet's purchase, and the order stays that wallet's", async () => {
      const node = transakNode();
      clients.signed = node.client;
      const { switchTo } = show();
      await buyFromNotice();
      widgetSays("TRANSAK_ORDER_SUCCESSFUL", { id: "o-1", status: "PROCESSING" });
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      switchTo(OTHER);
      expect(screen.queryByRole("dialog")).toBeNull();
      await advance(100);
      expect(readPendingManaOrder(OTHER)).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
      switchTo(ACCOUNT);
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      expect(screen.queryByRole("dialog")).toBeNull();
    });
  });

  describe("when it finds an order kept in this browser", () => {
    it("follows it and opens the dialog on its end, refreshing the balances where the MANA landed", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      const { invalidate } = show();
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(1));
      expect(screen.queryByRole("dialog")).toBeNull();
      node.answer((id) => nodeOrder({ id, status: "COMPLETED", cryptoAmount: 12.5, network: "polygon" }));
      expect(await screen.findByRole("heading", { name: "You're all set!" })).toBeInTheDocument();
      expect(screen.getByText("+12.5")).toBeInTheDocument();
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "polygon"] });
      const reads = node.reads("o-1");
      await advance(50);
      expect(node.reads("o-1")).toBe(reads);
      expect(screen.getAllByRole("dialog")).toHaveLength(1);
    });

    it("ends an order the widget said failed on a read still awaiting payment, with Try again", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "AWAITING_PAYMENT_FROM_USER" }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record({ hint: "failed" }));
      show();
      expect(await screen.findByRole("heading", { name: "The payment didn't go through" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });

    it.each([
      { status: "FAILED", heading: "The payment didn't go through" },
      { status: "CANCELLED", heading: "The purchase was cancelled" },
      { status: "REFUNDED", heading: "The payment was refunded" },
    ])("opens the dialog on a $status read, with Done and Try again, and forgets the order", async ({ status, heading }) => {
      const node = transakNode((id) => nodeOrder({ id, status }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      expect(await screen.findByRole("heading", { name: heading })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Done" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Try again" })).toBeInTheDocument();
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
    });

    it("says it stopped checking when the node refuses to read the order, and forgets it", async () => {
      const node = transakNode(() => ({ status: 404, body: { error: "Not Found" } }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Try again" })).toBeNull();
      expect(node.reads("o-1")).toBe(1);
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });

    it("follows only the connected account's order, and again when that account comes back", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      const { switchTo } = show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      switchTo("0x1111111111111111111111111111111111111111");
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      const reads = node.reads("o-1");
      await advance(60);
      expect(node.reads("o-1")).toBe(reads);
      switchTo(null);
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
      expect(readPendingManaOrder(ACCOUNT)?.orderId).toBe("o-1");
      switchTo(ACCOUNT);
      expect(words()).toHaveTextContent("Your MANA is on its way.");
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(reads));
    });

    it("drops one whose window passed before the page saw it, with no read and no dialog", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record({ startedAt: Date.now() - TRANSAK_FOLLOW_MS - 1 }));
      show();
      await waitFor(() => expect(readPendingManaOrder(ACCOUNT)).toBeNull());
      await advance(50);
      expect(node.reads("o-1")).toBe(0);
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(words()).toHaveTextContent("LAND purchases require MANA.");
    });

    it("keeps the backoff across a hidden tab: coming back reads no sooner than the retry was due", async () => {
      const node = transakNode(() => ({ status: 503, body: { ok: false, error: { code: "unavailable" } } }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      // One failure: the next read is due two polls later, 2 s.
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      setVisibility("hidden");
      setVisibility("visible");
      await advance(1_000);
      expect(node.reads("o-1")).toBe(1);
      await advance(1_000);
      expect(node.reads("o-1")).toBe(2);
    });

    it("reads no sooner than a poll after its last read when the tab is shown again", async () => {
      const node = transakNode((id) => nodeOrder({ id, status: "PROCESSING" }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      for (let flip = 0; flip < 5; flip += 1) {
        setVisibility("hidden");
        setVisibility("visible");
        await advance(100);
      }
      expect(node.reads("o-1")).toBe(1);
      await advance(500);
      expect(node.reads("o-1")).toBe(2);
    });

    it("starts a new order's follow with no backoff of its own, even right after the last one's failed read", async () => {
      const node = transakNode((id) => (id === "o-1" ? { status: 503, body: { ok: false, error: { code: "unavailable" } } } : nodeOrder({ id, status: "PROCESSING" })));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      anotherTabWrites(pendingManaOrderKey(ACCOUNT), JSON.stringify({ v: 1, ...record({ orderId: "o-2", startedAt: Date.now() }) }));
      await advance(0);
      expect(node.reads("o-2")).toBe(1);
    });

    it("reads nothing while the page is hidden", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      setVisibility("hidden");
      show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await advance(80);
      expect(node.reads("o-1")).toBe(0);
      setVisibility("visible");
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
    });

    it("keeps another window's notice off the order through its own long backoff wait", async () => {
      const node = transakNode(() => ({ status: 503, body: { error: "Service Unavailable" } }));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      await advance(2_000);
      await advance(4_000);
      expect(node.reads("o-1")).toBe(3);
      // The third failure waits 8 polls, far past a claim's 2: the renewal as it scheduled that wait holds the lease.
      await advance(4_000);
      expect(claimManaFollow(ACCOUNT, "o-1", "notice", 1_000, { tab: "another-window" })).toBe(false);
    });

    it("lets another window's notice take the order over once a read of its own hangs past two polls", async () => {
      const node = transakNode(() => new Promise<Answer>(() => undefined));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      await advance(1_000);
      expect(claimManaFollow(ACCOUNT, "o-1", "notice", 1_000, { tab: "another-window" })).toBe(false);
      await advance(1_500);
      expect(claimManaFollow(ACCOUNT, "o-1", "notice", 1_000, { tab: "another-window" })).toBe(true);
    });

    it("reads nothing while another window holds the order's lease, and takes it over once that lapses", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-1", tab: "another-window", until: Date.now() + 1_000 }));
      show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await advance(500);
      expect(node.reads("o-1")).toBe(0);
      await advance(600);
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
      expect(JSON.parse(localStorage.getItem(manaFollowerKey(ACCOUNT))!).tab).not.toBe("another-window");
    });

    it("leaves an end it read to the window whose notice took its lease while it read", async () => {
      let reply: (answer: Answer) => void = () => undefined;
      const node = transakNode(() => new Promise<Answer>((resolve) => (reply = resolve)));
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      // This read outlasted the lease, and another window's notice took it.
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-1", tab: "another-window", by: "notice", until: Date.now() + 100 }));
      reply(nodeOrder({ id: "o-1", status: "COMPLETED", cryptoAmount: 40, network: "polygon" }));
      await advance(5);
      expect(screen.queryByRole("heading", { name: "You're all set!" })).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)).not.toBeNull();
      expect(words()).toHaveTextContent("Your MANA is on its way.");
    });

    it("leaves the window's end to the window whose notice took its lease while a read ran past it", async () => {
      let reply: (answer: Answer) => void = () => undefined;
      const node = transakNode(() => new Promise<Answer>((resolve) => (reply = resolve)));
      clients.signed = node.client;
      // The order's 30-minute window closes 3 s from now.
      writePendingManaOrder(ACCOUNT, record({ startedAt: Date.now() - TRANSAK_FOLLOW_MS + 3_000 }));
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      // This read outlasted its 2 s lease, and another window's notice took it.
      await advance(2_500);
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-1", tab: "another-window", by: "notice", until: Date.now() + 60_000 }));
      // The read comes back still pending once the window has closed.
      await advance(1_000);
      reply(nodeOrder({ id: "o-1", status: "PROCESSING" }));
      await advance(5);
      expect(screen.queryByRole("heading", { name: "We stopped checking this order" })).toBeNull();
      expect(readPendingManaOrder(ACCOUNT)).not.toBeNull();
      expect(words()).toHaveTextContent("Your MANA is on its way.");
      await advance(3_000);
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(node.reads("o-1")).toBe(1);
      // The window that holds the lease ends the order: this one goes quiet with no dialog of its own.
      anotherTabWrites(pendingManaOrderKey(ACCOUNT), null);
      await waitFor(() => expect(words()).toHaveTextContent("LAND purchases require MANA."));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(node.reads("o-1")).toBe(1);
    });

    it("ends the window as it takes the lease back after its read past the window, with no further read", async () => {
      let reply: (answer: Answer) => void = () => undefined;
      const node = transakNode(() => new Promise<Answer>((resolve) => (reply = resolve)));
      clients.signed = node.client;
      // The order's 30-minute window closes 3 s from now.
      writePendingManaOrder(ACCOUNT, record({ startedAt: Date.now() - TRANSAK_FOLLOW_MS + 3_000 }));
      show(ACCOUNT, { ...PACE, noticePollMs: 1_000 });
      await waitFor(() => expect(node.reads("o-1")).toBe(1));
      // This read outlasted its 2 s lease, and another window's notice took it, for a read of its own as slow.
      await advance(2_500);
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-1", tab: "another-window", by: "notice", until: Date.now() + 1_500 }));
      await advance(1_000);
      reply(nodeOrder({ id: "o-1", status: "PROCESSING" }));
      await advance(5);
      expect(screen.queryByRole("heading", { name: "We stopped checking this order" })).toBeNull();
      // The other window's lease lapses mid-read: this notice takes it back and ends the window, rather than reading.
      await advance(1_500);
      expect(await screen.findByRole("heading", { name: "We stopped checking this order" })).toBeInTheDocument();
      expect(node.reads("o-1")).toBe(1);
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
    });

    it("gives its lease up when it stops reading, so another window's notice can read at once", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
      expect(localStorage.getItem(manaFollowerKey(ACCOUNT))).not.toBeNull();
      setVisibility("hidden");
      await waitFor(() => expect(localStorage.getItem(manaFollowerKey(ACCOUNT))).toBeNull());
    });

    it("keeps View status's dialog's lease as the notice stops for it, and frees it when the dialog closes", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
      const before = node.reads("o-1");
      fireEvent.click(screen.getByRole("button", { name: "View status" }));
      await screen.findByRole("heading", { name: "Your MANA is on its way!" });
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(before));
      // Another window's notice may not read while this dialog follows.
      expect(claimManaFollow(ACCOUNT, "o-1", "notice", 1_000, { tab: "another-window" })).toBe(false);
      // Hidden, this tab's notice doesn't take over once the dialog closes: the lease is free.
      setVisibility("hidden");
      fireEvent.click(screen.getByRole("button", { name: "Close" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(claimManaFollow(ACCOUNT, "o-1", "notice", 1_000, { tab: "another-window" })).toBe(true);
    });

    it("lets View status's dialog read while another window's notice holds the lease", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      localStorage.setItem(manaFollowerKey(ACCOUNT), JSON.stringify({ orderId: "o-1", tab: "another-window", until: Date.now() + 60_000 }));
      show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      await advance(50);
      expect(node.reads("o-1")).toBe(0);
      fireEvent.click(screen.getByRole("button", { name: "View status" }));
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
    });

    it.each([
      { status: "COMPLETED", heading: "You're all set!" },
      { status: "PROCESSING", heading: "We stopped checking this order" },
    ])("reads once on coming back after the window passed, and a $status read decides the end", async ({ status, heading }) => {
      const node = transakNode((id) => nodeOrder({ id, status, cryptoAmount: 5 }));
      clients.signed = node.client;
      // Hidden from minute 1 of the order's window to minute 31.
      writePendingManaOrder(ACCOUNT, record({ startedAt: Date.now() - 60_000 }));
      setVisibility("hidden");
      show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      vi.setSystemTime(Date.now() + TRANSAK_FOLLOW_MS);
      setVisibility("visible");
      expect(await screen.findByRole("heading", { name: heading })).toBeInTheDocument();
      expect(node.reads("o-1")).toBe(1);
      expect(readPendingManaOrder(ACCOUNT)).toBeNull();
      await advance(50);
      expect(node.reads("o-1")).toBe(1);
    });

    it("returns to Buy MANA with no dialog when another tab ends the order, and refreshes both networks' balances", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      const { invalidate } = show();
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
      anotherTabWrites(pendingManaOrderKey(ACCOUNT), null);
      await waitFor(() => expect(words()).toHaveTextContent("LAND purchases require MANA."));
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["shop-mana-balance"] });
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "ethereum"] });
      expect(invalidate).toHaveBeenCalledWith({ queryKey: ["private", ACCOUNT, "account", "mana-balance", "polygon"] });
    });

    it("follows a new order another tab started in its place, with no dialog for the old one", async () => {
      const node = transakNode();
      clients.signed = node.client;
      writePendingManaOrder(ACCOUNT, record());
      show();
      await waitFor(() => expect(node.reads("o-1")).toBeGreaterThan(0));
      anotherTabWrites(pendingManaOrderKey(ACCOUNT), JSON.stringify({ v: 1, ...record({ orderId: "o-2", startedAt: Date.now() }) }));
      await waitFor(() => expect(node.reads("o-2")).toBeGreaterThan(1));
      const old = node.reads("o-1");
      await advance(50);
      expect(node.reads("o-1")).toBe(old);
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(words()).toHaveTextContent("Your MANA is on its way.");
    });

    it("reads the order whatever case the wallet's address is spelled in on either entry", async () => {
      const node = transakNode();
      clients.signed = node.client;
      // Wallets keeps it under the signer's address; LAND reads with the connected account's spelling.
      writePendingManaOrder(ACCOUNT, record());
      show(CHECKSUMMED);
      await waitFor(() => expect(words()).toHaveTextContent("Your MANA is on its way."));
    });
  });
});
