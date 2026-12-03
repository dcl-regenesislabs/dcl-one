// @vitest-environment jsdom
import "../../test-setup";
import { useQueryClient, type QueryClient } from "@tanstack/react-query";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { SHOP_QUERY_KEYS } from "@shop/checkout/lib/after-purchase";
import { createDemo, DemoShell } from "../../checkout/demo";
import { APPROVAL_REVERTED, APPROVAL_STILL_PENDING, TxPendingError, TxRevertedError } from "../../market/lib/tx";
import { TRADE_ASSET, type Trade } from "../../market/lib/trades";
import { buyTradeWithMana } from "../../market/purchase/executeOrder";
import type { ManaWei } from "@shop/model/money";
import { BOOK } from "@shop/payment/fixtures";
import LandTradeBuy from "./LandTradeBuy";
import { ReviewEndedError } from "@shop/model/review";

// The wallet's side of the trade is not under test here: it settles at once with one transaction.
vi.mock("../../market/purchase/executeOrder", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../market/purchase/executeOrder")>()),
  buyTradeWithMana: vi.fn(async () => `0x${"e".repeat(64)}`),
}));

/** The page's query client, as the dialog's own page holds it. */
let pageQueries: QueryClient | null = null;
function QueryProbe() {
  pageQueries = useQueryClient();
  return null;
}

const PRICE = 10n ** 18n;
/** A LAND listing priced in MANA on Polygon: only what the dialog reads of it. */
const trade = { id: "trade-1", contract: `0x${"4".repeat(40)}`, chainId: 137, sent: [], received: [{ assetType: TRADE_ASSET.ERC20, amount: PRICE.toString() }] } as unknown as Trade;
/** The LAND on sale, as its page keys it (contract in lowercase). */
const LAND = { contractAddress: `0x${"ab".repeat(20)}`, tokenId: "77" };
const contract = LAND.contractAddress;
const buyer = BOOK.buyer.toLowerCase();
const SALE = `0x${"d".repeat(64)}`;

/** What the page holds when Buy is pressed: what a purchase of this LAND makes stale, and what it does not. */
const stale = {
  balance: [SHOP_QUERY_KEYS.manaBalance, buyer, 137],
  owned: ["owned-token", contract, LAND.tokenId, buyer],
};
const untouched = {
  otherParcel: ["owned-token", contract, "78", buyer],
  otherToken: ["owned-token", `0x${"6".repeat(40)}`, "9", buyer],
};
/** The page's hook for a sale still confirming. */
let onPending = vi.fn();

/** Opens the dialog over a page holding those queries, and presses Buy. */
async function buy(land?: typeof LAND) {
  onPending = vi.fn();
  const demo = createDemo({ session: "web3" });
  render(
    <DemoShell demo={demo} path="/shop/lands">
      <QueryProbe />
      <LandTradeBuy name="Parcel 1,2" tradeId="trade-1" quoted={PRICE as ManaWei} onClose={() => {}} loadTrade={async () => trade} land={land} onPending={onPending} />
    </DemoShell>,
  );
  act(() => {
    for (const key of [...Object.values(stale), ...Object.values(untouched)]) pageQueries!.setQueryData(key, null);
  });
  // Enabled once the listing and the wallet's network are read.
  expect(screen.getByRole("dialog", { name: "Buy Parcel 1,2" })).toHaveProperty("tagName", "DIALOG");
  await vi.waitFor(() => expect(screen.getByTestId("order-buy")).toBeEnabled());
  await act(async () => fireEvent.click(screen.getByTestId("order-buy")));
}

const invalidated = (keys: Record<string, unknown[]>) =>
  Object.fromEntries(Object.entries(keys).map(([name, key]) => [name, pageQueries!.getQueryState(key)?.isInvalidated]));
const all = (keys: Record<string, unknown[]>, value: boolean) => Object.fromEntries(Object.keys(keys).map((name) => [name, value]));

/** The sale went out (its hash reached `onSubmitted`) and then its wait ran out. */
const saleStillConfirming = async (opts: { onSubmitted?: (hash: string) => void }) => {
  opts.onSubmitted?.(SALE);
  throw new TxPendingError(SALE, "The purchase");
};

describe("LandTradeBuy", () => {
  it("Buy is offered only once the loaded trade is the one the dialog shows, never on an earlier order's", async () => {
    const demo = createDemo({ session: "web3" });
    const trade2 = { ...trade, id: "trade-2" } as unknown as Trade;
    let answerTrade2 = (_: Trade): void => {};
    const loadTrade = (id: string) => (id === "trade-1" ? Promise.resolve(trade) : new Promise<Trade>((r) => (answerTrade2 = r)));
    const dialog = (tradeId: string) => (
      <DemoShell demo={demo} path="/shop/lands">
        <LandTradeBuy name="Parcel 1,2" tradeId={tradeId} quoted={PRICE as ManaWei} onClose={() => {}} loadTrade={loadTrade} />
      </DemoShell>
    );
    const view = render(dialog("trade-1"));
    await vi.waitFor(() => expect(screen.getByTestId("order-buy")).toBeEnabled());
    view.rerender(dialog("trade-2"));
    expect(screen.getByTestId("order-buy")).toBeDisabled();
    await act(async () => answerTrade2(trade2));
    await vi.waitFor(() => expect(screen.getByTestId("order-buy")).toBeEnabled());
  });

  it("a trade replaced while the wallet handles Buy revokes that press: the sale it held isn't sent, and Buy waits for the new trade", async () => {
    // The executor holds at the wallet, then sends only if the press's token is still live (as its primitives do).
    let release = (): void => {};
    const sent: string[] = [];
    let token: { live(): boolean } | null = null;
    vi.mocked(buyTradeWithMana).mockImplementationOnce(async (opts) => {
      token = opts.review;
      await new Promise<void>((r) => (release = r));
      if (!opts.review.live()) throw new ReviewEndedError();
      sent.push(opts.trade.id);
      return `0x${"e".repeat(64)}`;
    });
    const demo = createDemo({ session: "web3" });
    const trade2 = { ...trade, id: "trade-2" } as unknown as Trade;
    let answerTrade2 = (_: Trade): void => {};
    const loadTrade = (id: string) => (id === "trade-1" ? Promise.resolve(trade) : new Promise<Trade>((r) => (answerTrade2 = r)));
    const dialog = (tradeId: string, changed: boolean) => (
      <DemoShell demo={demo} path="/shop/lands">
        <QueryProbe />
        <LandTradeBuy name="Parcel 1,2" tradeId={tradeId} quoted={PRICE as ManaWei} onClose={() => {}} loadTrade={loadTrade} changed={changed} />
      </DemoShell>
    );
    const view = render(dialog("trade-1", false));
    await vi.waitFor(() => expect(screen.getByTestId("order-buy")).toBeEnabled());
    await act(async () => fireEvent.click(screen.getByTestId("order-buy")));
    expect(token!.live()).toBe(true);
    // The page now shows another trade for this LAND: the open dialog is told.
    view.rerender(dialog("trade-2", true));
    expect(token!.live()).toBe(false);
    await act(async () => release());
    expect(sent).toEqual([]);
    expect(screen.getByTestId("purchase-changed")).toBeTruthy();
    // Trade 1 was loaded, trade 2 not yet: nothing is offered for the trade the dialog now shows until it is.
    expect(screen.getByTestId("order-buy")).toBeDisabled();
    await act(async () => answerTrade2(trade2));
    expect(screen.getByTestId("order-buy")).toBeDisabled();
  });


  it("a bought LAND trade has the page read its MANA balance again", async () => {
    await buy();
    await vi.waitFor(() => expect(invalidated({ balance: stale.balance })).toEqual({ balance: true }));
  });

  // Only the page's TanStack keys: the LAND page's own re-read (its useShopQuery reads) is LandBranch.buy.test's.
  it("a bought LAND trade marks that LAND's query keys stale, and no other parcel's or token's", async () => {
    await buy(LAND);
    await vi.waitFor(() => expect(invalidated(stale)).toEqual(all(stale, true)));
    expect(invalidated(untouched)).toEqual(all(untouched, false));
    expect(onPending).not.toHaveBeenCalled();
  });

  it("a sale still confirming reads the balance and that LAND again too, and tells the page", async () => {
    vi.mocked(buyTradeWithMana).mockImplementationOnce(saleStillConfirming);
    await buy(LAND);
    await screen.findByText(/The purchase was sent and is still confirming/);
    expect(invalidated(stale)).toEqual(all(stale, true));
    expect(invalidated(untouched)).toEqual(all(untouched, false));
    expect(onPending).toHaveBeenCalledExactlyOnceWith(SALE);
  });

  it("an approval still confirming sent no sale: it says so, offers no second Buy and reads nothing again", async () => {
    // The MANA approval's wait ran out: the sale was never sent, so onSubmitted never ran.
    vi.mocked(buyTradeWithMana).mockRejectedValueOnce(new TxPendingError(`0x${"a".repeat(64)}`, "The MANA approval"));
    await buy(LAND);
    await screen.findByText(APPROVAL_STILL_PENDING);
    // The approval to watch, on the listing's chain.
    expect(screen.getByRole("link", { name: "View transaction" }).getAttribute("href")).toBe(`https://polygonscan.com/tx/0x${"a".repeat(64)}`);
    expect(screen.queryByText(/The purchase was sent/)).toBeNull();
    // No second Buy while the approval confirms: it would send a second approval.
    expect(screen.queryByTestId("order-buy")).toBeNull();
    expect(invalidated(stale)).toEqual(all(stale, false));
    expect(onPending).not.toHaveBeenCalled();
  });

  it("a sale sent and then lost track of reads the balance and that LAND again", async () => {
    vi.mocked(buyTradeWithMana).mockImplementationOnce(async (opts) => {
      opts.onSubmitted?.(SALE);
      throw new Error("the receipt read failed");
    });
    await buy(LAND);
    await screen.findByText(/The purchase was sent and is still confirming/);
    expect(invalidated(stale)).toEqual(all(stale, true));
    expect(onPending).toHaveBeenCalledExactlyOnceWith(SALE);
  });

  it("an approval that reverted sent no sale: it says so, and reads nothing again", async () => {
    vi.mocked(buyTradeWithMana).mockRejectedValueOnce(new TxRevertedError(`0x${"a".repeat(64)}`));
    await buy(LAND);
    await screen.findByText(APPROVAL_REVERTED);
    expect(screen.queryByText(/listing may have been sold/)).toBeNull();
    expect(invalidated(stale)).toEqual(all(stale, false));
    expect(onPending).not.toHaveBeenCalled();
  });

  it("a declined LAND trade spent nothing and reads nothing again", async () => {
    vi.mocked(buyTradeWithMana).mockRejectedValueOnce(new Error("User rejected the request."));
    await buy(LAND);
    await screen.findByText(/Nothing was bought/);
    expect(invalidated(stale)).toEqual(all(stale, false));
    expect(onPending).not.toHaveBeenCalled();
  });
});
