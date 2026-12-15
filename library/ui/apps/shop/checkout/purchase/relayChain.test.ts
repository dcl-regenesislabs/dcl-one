// @vitest-environment jsdom
// The relay runs calls on the chain this deployment settles on (Polygon, or Amoy on a test deployment) and on no other:
// an Ethereum sale and its approval (granted at its step, before the sale, which only reads it) leave from a wallet that
// pays its own gas, with no meta-transaction signed and
// nothing posted to the relay, and a caller with no such wallet (a managed one, one of no known kind, the in-world
// relay-only Shop) sends nothing, not even the approval. The deployment's own chain keeps its relayed path.

import { reviewAttempt } from "@shop/model/review";
import { decodeFunctionData, encodeFunctionResult, type Hex } from "viem";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CREDITS_MANAGER_ABI, ERC20_ABI, ERC721_ABI, MARKETPLACE_ABI, OFFCHAIN_META_TX_ABI } from "@shop/checkout/chain/abi";
import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import type { WalletKind } from "../../session";
import { requireContracts } from "../chain/contracts";
import { isNoSender } from "../chain/sender";
import { createFakeChain, createFakeLocks, createFakeRelay, createFakeShop, createFakeWallet, resaleTrade } from "../fakes";
import { AuthorizationKind, ExactGrantUnavailableError, GrantInProgressElsewhereError, setAuthorization } from "../lib/authorizations";
import { AllowanceShortError, DirectSaleHeldError, grantDirect, SaleAllowanceUnreadError } from "../lib/directGrant";
import { directGrantKey, exactGrantLock } from "@shop/checkout/persistenceKeys";
import { webLock } from "../../../../../web-core/web-lock";
import { ASSET_TYPE, type SignedTrade } from "./encoding";
import { acceptPayingMana, buyWithCreditsAndMana, mintPayingMana, SaleCancelledError } from "./mana";
import type { RailContext } from "./rail";

const MANA = 10n ** 18n;
const BUYER = BOOK.buyer.toLowerCase();
const PRICE = 12n * MANA;
const ETH_MANA = requireContracts(CHAIN.ETHEREUM).mana.address.toLowerCase();
const ETH_MARKET = requireContracts(CHAIN.ETHEREUM).offChainMarketplaces[0]!;
const AMOY_MARKET = requireContracts(CHAIN.AMOY).offChainMarketplaces[0]!;
const POLYGON_MARKET = BOOK.marketplace.contract.toLowerCase();
const ETH_COLLECTION = "0x00000000000000000000000000000000000e7c01";
const SIGNATURE_PROMPTS = new Set(["eth_signTypedData_v4", "eth_signTypedData", "eth_sign", "personal_sign"]);

/** A resale of an Ethereum wearable on the Ethereum OffChainMarketplaceV3, for 12 MANA. */
function ethereumTrade(): SignedTrade {
  return resaleTrade({
    id: "trade-eth-1",
    chainId: CHAIN.ETHEREUM,
    contract: ETH_MARKET.address,
    network: "ETHEREUM",
    sent: [{ assetType: ASSET_TYPE.ERC721, contractAddress: ETH_COLLECTION, tokenId: "7", extra: "0x" }],
    received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: ETH_MANA, amount: PRICE.toString(), extra: "0x", beneficiary: BOOK.reseller }],
  });
}

/** The same resale on another chain's marketplace (Polygon's by default), its MANA at that chain's token. */
function tradeOn(chainId: number, contract: string): SignedTrade {
  return resaleTrade({
    id: `trade-${chainId}`,
    chainId: chainId as SignedTrade["chainId"],
    contract,
    received: [{ assetType: ASSET_TYPE.ERC20, contractAddress: requireContracts(chainId as SignedTrade["chainId"]).mana.address, amount: PRICE.toString(), extra: "0x", beneficiary: BOOK.reseller }],
  });
}

/**
 * The fake chain, relay and a wallet on `chainId` that mines what it sends: an `approve` sets the allowance it decodes
 * (token, spender and amount, never a fixed one), and every send gets a successful receipt.
 */
function rail(opts: { chainId: number; walletKind?: WalletKind | null; relayOnly?: boolean; gasless?: boolean }) {
  const chain = createFakeChain();
  const relay = createFakeRelay({ chain, chainId: opts.chainId });
  const shop = createFakeShop({ reportCreditSubmission: () => ({ recorded: 1 }) });
  let n = 0;
  const wallet = createFakeWallet({
    chainId: opts.chainId,
    onSend: (tx) => {
      const hash = `0x${(++n).toString(16).padStart(64, "0")}` as Hex;
      if (tx.data.startsWith("0x095ea7b3")) {
        const { args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
        const [spender, amount] = args as [string, bigint];
        chain.allowances.set(`${opts.chainId}:${BUYER}:${spender.toLowerCase()}`, amount);
      }
      chain.receipts.set(hash.toLowerCase(), "success");
      return hash;
    },
  });
  let clock = 0;
  const ctx: RailContext = {
    buyer: BUYER,
    provider: wallet,
    reader: chain,
    client: shop.client,
    walletKind: opts.walletKind === undefined ? "web3" : opts.walletKind,
    relayOnly: opts.relayOnly,
    review: reviewAttempt(),
    relayerUrl: "https://node.test/transactions-api/v1",
    fetchImpl: relay.fetchImpl,
    locks: createFakeLocks(),
    gasless: opts.gasless ?? true,
    wait: {
      timeoutMs: 30,
      pollMs: 10,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
      },
    },
  };
  const signatures = () => wallet.requests.filter((r) => SIGNATURE_PROMPTS.has(r.method));
  const sends = () => wallet.requests.filter((r) => r.method === "eth_sendTransaction");
  return { chain, relay, wallet, ctx, signatures, sends };
}

/** The function a call runs, by its ABI: `accept` sent as is, or wrapped in a meta-transaction. */
function marketCall(data: Hex): string {
  try {
    return decodeFunctionData({ abi: MARKETPLACE_ABI, data }).functionName;
  } catch {
    return decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data }).functionName;
  }
}

function deployedOn(settlementChainId: number) {
  (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__ = { settlementChainId };
}

afterEach(() => {
  delete (window as { __SHOP_CHAIN__?: unknown }).__SHOP_CHAIN__;
  localStorage.clear();
});

describe("an Ethereum sale, on a Polygon deployment with the relay on", () => {
  it("a web3 wallet on Ethereum sends the accept itself: no meta-transaction signed, nothing posted to the relay", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    r.chain.allowances.set(`${CHAIN.ETHEREUM}:${BUYER}:${ETH_MARKET.address.toLowerCase()}`, PRICE);
    const hash = await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
    expect(hash).toMatch(/^0x0+1$/);
    expect(r.wallet.sent).toHaveLength(1);
    expect(r.wallet.sent[0]!.to.toLowerCase()).toBe(ETH_MARKET.address.toLowerCase());
    expect(marketCall(r.wallet.sent[0]!.data)).toBe("accept");
    expect(r.signatures()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("short of allowance, it buys nothing and asks for no approval of its own: its step grants that, before it", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    r.chain.allowances.set(`${CHAIN.ETHEREUM}:${BUYER}:${ETH_MARKET.address.toLowerCase()}`, PRICE - 1n);
    await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(AllowanceShortError);
    expect(r.sends()).toHaveLength(0);
    expect(r.signatures()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("an allowance it can't read is not taken for enough, nor told as short: it buys nothing and asks for nothing", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    r.ctx.reader = { ...r.chain, call: () => Promise.reject(new Error("the RPC is down")) };
    await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
    expect(r.sends()).toHaveLength(0);
  });

  describe("its allowance, read right before the sale until a node behind the approval's shows it", () => {
    const ALLOWANCE = `${CHAIN.ETHEREUM}:${BUYER}:${ETH_MARKET.address.toLowerCase()}`;
    /** The rail, its allowance as `answer` gives it on each read (from 1), a read that throws failing. */
    function read(answer: (n: number) => bigint) {
      const r = rail({ chainId: CHAIN.ETHEREUM });
      let reads = 0;
      r.ctx.reader = {
        ...r.chain,
        call: (chainId, to, data, signal) => {
          if (data.startsWith("0xdd62ed3e")) r.chain.allowances.set(ALLOWANCE, answer(++reads));
          return r.chain.call(chainId, to, data, signal);
        },
      };
      return { ...r, reads: () => reads };
    }

    it("buys once a later read covers it, a second apart, with nothing asked for meanwhile", async () => {
      const r = read((n) => (n < 3 ? 0n : PRICE));
      await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(r.reads()).toBe(3);
      expect(r.ctx.wait!.now!()).toBe(2_000);
      expect(r.sends().map((t) => marketCall((t.params![0] as { data: Hex }).data))).toEqual(["accept"]);
    });

    const down = (): bigint => {
      throw new Error("the RPC is down");
    };

    it.each([
      ["short", () => PRICE - 1n, AllowanceShortError],
      ["unreadable", down, SaleAllowanceUnreadError],
      ["short once and otherwise unreadable", (n: number) => (n === 4 ? PRICE - 1n : down()), AllowanceShortError],
    ])("buys nothing after five reads that find it %s, and asks for nothing", async (_name, answer, error) => {
      const r = read(answer);
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(error);
      expect(r.reads()).toBe(5);
      expect(r.sends()).toHaveLength(0);
      expect(r.signatures()).toHaveLength(0);
    });

    it("buys once a read covers it after reads it couldn't make", async () => {
      const r = read((n) => (n < 3 ? down() : PRICE));
      await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(r.reads()).toBe(3);
      expect(r.sends().map((t) => marketCall((t.params![0] as { data: Hex }).data))).toEqual(["accept"]);
    });

    it("reads no more once the purchase ends while it waits", async () => {
      const r = read(() => 0n);
      const review = reviewAttempt();
      r.ctx.review = review;
      r.ctx.wait = { ...r.ctx.wait, sleep: async () => review.revoke() };
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(SaleCancelledError);
      expect(r.reads()).toBe(1);
      expect(r.sends()).toHaveLength(0);
    });
  });

  describe("its approval's record and lock, right before the wallet is asked", () => {
    const AUTH = { kind: AuthorizationKind.Allowance, contractAddress: ETH_MANA, spenderAddress: ETH_MARKET.address.toLowerCase(), chainId: CHAIN.ETHEREUM } as const;
    const ALLOWANCE = `${CHAIN.ETHEREUM}:${BUYER}:${ETH_MARKET.address.toLowerCase()}`;
    const hold = (leg: "reset" | "cap") => localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ at: Date.now(), attempt: "earlier", leg, hash: `0x${"9".repeat(64)}` }));
    /** A rail whose allowance covers the sale, running `onRead` before each allowance read (given its count, from 1). */
    function covered(onRead: (n: number) => void = () => {}) {
      const r = rail({ chainId: CHAIN.ETHEREUM });
      r.chain.allowances.set(ALLOWANCE, PRICE);
      let reads = 0;
      r.ctx.reader = {
        ...r.chain,
        call: (chainId, to, data, signal) => {
          if (data.startsWith("0xdd62ed3e")) onRead(++reads);
          return r.chain.call(chainId, to, data, signal);
        },
      };
      return { ...r, reads: () => reads };
    }
    const LOCK = exactGrantLock(AUTH, BUYER);
    /**
     * `r`'s locks, counting each ask for the approval's lock and each refused, and running `onRefused` after a refusal (given
     * its count, from 1).
     */
    function watched(r: { ctx: RailContext }, onRefused: (n: number) => void = () => {}) {
      const base = r.ctx.locks!;
      let asks = 0;
      let refused = 0;
      r.ctx.locks = {
        ...base,
        request: (name: string, options: LockOptions, callback: LockGrantedCallback<unknown>) => {
          if (name !== LOCK) return base.request(name, options, callback);
          asks++;
          return base.request(name, options, (lock) => {
            if (!lock) onRefused(++refused);
            return callback(lock);
          });
        },
      } as LockManager;
      return { asks: () => asks, refused: () => refused };
    }

    it("a clearing this browser holds stops it before the wallet is asked: nothing sent, nor marked submitted", async () => {
      const r = covered();
      hold("reset");
      const onSigned = vi.fn();
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned })).rejects.toMatchObject({ name: "DirectSaleHeldError", reason: "reset" });
      expect(r.reads()).toBe(1);
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
    });

    it("a clearing recorded while it reads its allowance stops it too, after the allowance and chain checks", async () => {
      const r = covered((n) => n === 1 && hold("reset"));
      const onSigned = vi.fn();
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned })).rejects.toMatchObject({ reason: "reset" });
      expect(r.wallet.requests.map((q) => q.method)).toContain("eth_chainId");
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
    });

    it("a record that can't be read once it read its allowance stops it too, before the wallet is asked", async () => {
      const r = covered((n) => n === 1 && localStorage.setItem(directGrantKey(AUTH, BUYER), "{held"));
      const onSigned = vi.fn();
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned })).rejects.toMatchObject({
        name: "DirectSaleHeldError",
        reason: "malformed",
        message: "This browser's record of an earlier MANA approval couldn't be read, so the purchase wasn't submitted.",
      });
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
    });

    it("a mint off the relay's chain stops the same way: a Polygon mint on an Amoy deployment", async () => {
      deployedOn(CHAIN.AMOY);
      const store = requireContracts(CHAIN.POLYGON).collectionStore!.address.toLowerCase();
      const mint = { chainId: CHAIN.POLYGON, item: { collection: BOOK.collection, itemId: "7", priceWei: PRICE.toString() } } as const;
      const r = rail({ chainId: CHAIN.POLYGON });
      r.chain.allowances.set(`${CHAIN.POLYGON}:${BUYER}:${store}`, PRICE);
      const auth = { kind: AuthorizationKind.Allowance, contractAddress: requireContracts(CHAIN.POLYGON).mana.address, spenderAddress: store, chainId: CHAIN.POLYGON } as const;
      localStorage.setItem(directGrantKey(auth, BUYER), JSON.stringify({ at: Date.now(), attempt: "earlier", leg: "reset" }));
      await expect(mintPayingMana(r.ctx, { mints: [mint], chainId: CHAIN.POLYGON })).rejects.toMatchObject({ reason: "reset" });
      expect(r.sends()).toHaveLength(0);
    });

    it("a record it can't read, which may hold a clearing, stops it", async () => {
      const r = covered();
      localStorage.setItem(directGrantKey(AUTH, BUYER), "{held");
      const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      await expect(sale).rejects.toBeInstanceOf(DirectSaleHeldError);
      await expect(sale).rejects.toMatchObject({ reason: "malformed", message: "This browser's record of an earlier MANA approval couldn't be read, so the purchase wasn't submitted." });
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    /** Makes this browser's storage unreadable from now on: a read of the record throws, or the page can't reach it at all. */
    function blockStorage(how: "read" | "page") {
      if (how === "page") {
        return vi.spyOn(window, "localStorage", "get").mockImplementation(() => {
          throw new DOMException("The operation is insecure.", "SecurityError");
        });
      }
      const getItem = Storage.prototype.getItem;
      return vi.spyOn(Storage.prototype, "getItem").mockImplementation(function (this: Storage, key: string) {
        if (key === directGrantKey(AUTH, BUYER)) throw new DOMException("The operation is insecure.", "SecurityError");
        return getItem.call(this, key);
      });
    }

    it.each([
      ["a read of it throws, before any allowance read", "read", 0],
      ["the page can't reach it, before any allowance read", "page", 0],
      ["a read of it throws once it read its allowance", "read", 1],
    ] as const)("storage it can no longer read after a clearing was recorded there stops it, and says so: %s", async (_name, how, readsFirst) => {
      const r = covered((n) => n === readsFirst && spies.push(blockStorage(how)));
      const spies: { mockRestore: () => void }[] = [];
      hold("reset");
      const kept = localStorage.getItem(directGrantKey(AUTH, BUYER));
      const write = vi.spyOn(Storage.prototype, "setItem");
      const onSigned = vi.fn();
      if (readsFirst === 0) spies.push(blockStorage(how));
      try {
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned })).rejects.toMatchObject({
          name: "DirectSaleHeldError",
          reason: "storage",
          message: "This browser couldn't read this site's storage, where it keeps track of your earlier MANA approvals, so the purchase wasn't submitted. Check that your browser lets this site store data, then try again.",
        });
        expect(write).not.toHaveBeenCalled();
      } finally {
        for (const spy of spies) spy.mockRestore();
        write.mockRestore();
      }
      expect(r.reads()).toBe(readsFirst);
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
      expect(localStorage.getItem(directGrantKey(AUTH, BUYER))).toBe(kept);
    });

    it("a held cap doesn't: it can only set the cap, and the accept leaves from the wallet", async () => {
      const r = covered();
      hold("cap");
      await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(r.sends().map((t) => marketCall((t.params![0] as { data: Hex }).data))).toEqual(["accept"]);
    });

    it("another window holding its approval's lock stops it before anything is read or sent, after five asks, never taking it", async () => {
      const r = covered();
      const fake = r.ctx.locks as ReturnType<typeof createFakeLocks>;
      const release = await webLock(r.ctx.locks, LOCK);
      const seen = watched(r);
      try {
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toMatchObject({ name: "DirectSaleHeldError", reason: "busy" });
        expect(seen.asks()).toBe(5);
        expect(seen.refused()).toBe(5);
        expect(fake.held.has(LOCK)).toBe(true);
        expect(fake.waiting(LOCK)).toBe(0);
      } finally {
        release?.();
      }
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    it("finds its lock again when the browser frees it a moment after the step's approval let it go: one approval, then the sale, confirmed", async () => {
      const r = rail({ chainId: CHAIN.ETHEREUM });
      r.ctx.locks = createFakeLocks({ freesAfterMs: 20 });
      const seen = watched(r);
      await grantDirect({ auth: AUTH, cap: PRICE, provider: r.wallet, account: BUYER, walletKind: "web3", reader: r.chain, review: reviewAttempt(), wait: r.ctx.wait, locks: r.ctx.locks });
      const hash = await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(r.wallet.sent.map((t) => t.to.toLowerCase())).toEqual([ETH_MANA, ETH_MARKET.address.toLowerCase()]);
      expect(decodeFunctionData({ abi: ERC20_ABI, data: r.wallet.sent[0]!.data }).args).toEqual([expect.stringMatching(new RegExp(ETH_MARKET.address.slice(2), "i")), PRICE]);
      expect(marketCall(r.wallet.sent[1]!.data)).toBe("accept");
      expect(r.chain.receipts.get(hash.toLowerCase())).toBe("success");
      // The step's approval took it once; the sale found it still taken, then took it.
      expect(seen.refused()).toBeGreaterThan(0);
      expect(seen.asks()).toBe(seen.refused() + 2);
    });

    it("stops asking once the purchase is closed during a wait: cancelled, nothing read or sent", async () => {
      const r = covered();
      const release = await webLock(r.ctx.locks, LOCK);
      const review = reviewAttempt();
      r.ctx.review = review;
      const seen = watched(r, () => setTimeout(() => review.revoke(), 10));
      try {
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(SaleCancelledError);
      } finally {
        release?.();
      }
      expect(seen.asks()).toBe(1);
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    it("waits for nothing once the purchase is closed before a wait: cancelled at once", async () => {
      const r = covered();
      const release = await webLock(r.ctx.locks, LOCK);
      const review = reviewAttempt();
      r.ctx.review = review;
      const seen = watched(r, () => review.revoke());
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      try {
        const ended = vi.fn();
        const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE }).catch((e: unknown) => {
          ended(e);
        });
        // No timer runs: a sale that waited before reading the review would still be waiting.
        await vi.advanceTimersByTimeAsync(0);
        expect(ended).toHaveBeenCalledWith(expect.any(SaleCancelledError));
        await vi.runAllTimersAsync();
        await sale;
      } finally {
        vi.useRealTimers();
        release?.();
      }
      expect(seen.asks()).toBe(1);
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    it.each([
      ["a clearing it then holds stops the sale before the wallet is asked", "reset"],
      ["a newer floor it then kept answers no read", "floor"],
    ])("once it takes the lock another window let go while it waited, what that window did holds: %s", async (_name, did) => {
      const r = covered();
      r.ctx.reader = { ...r.ctx.reader, blockNumber: async () => 20n };
      const release = await webLock(r.ctx.locks, LOCK);
      watched(r, (n) => {
        if (n !== 1) return;
        setTimeout(() => {
          if (did === "reset") hold("reset");
          else localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ floor: "30" }));
          release?.();
        }, 10);
      });
      const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      if (did === "reset") {
        await expect(sale).rejects.toMatchObject({ name: "DirectSaleHeldError", reason: "reset" });
        expect(r.reads()).toBe(1);
      } else {
        await expect(sale).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
        expect(r.reads()).toBe(0);
      }
      expect(r.sends()).toHaveLength(0);
    });

    it.each([
      ["ignores its abort", false],
      ["stops at its abort", true],
    ])("with no floor yet, takes a first read that hangs on a node that %s for no answer once its bound passes: nothing sent, the lock let go, and a late answer starts nothing", async (_name, stops) => {
      const r = rail({ chainId: CHAIN.ETHEREUM });
      const fake = r.ctx.locks as ReturnType<typeof createFakeLocks>;
      const signals: (AbortSignal | undefined)[] = [];
      const answers: ((data: Hex) => void)[] = [];
      r.ctx.reader = {
        ...r.chain,
        call: (chainId, to, data, signal) => {
          if (!data.startsWith("0xdd62ed3e")) return r.chain.call(chainId, to, data, signal);
          signals.push(signal);
          return new Promise<Hex>((resolve, reject) => {
            answers.push(resolve);
            if (stops) signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
          });
        },
      };
      const onSigned = vi.fn();
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      try {
        const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned });
        const ended = expect(sale).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
        await vi.advanceTimersByTimeAsync(5_000 - 1);
        // Still within the first read's bound: the lock is held and nothing more is read.
        expect(signals).toHaveLength(1);
        expect(fake.held.has(exactGrantLock(AUTH, BUYER))).toBe(true);
        await vi.advanceTimersByTimeAsync(5 * 5_000);
        await ended;
      } finally {
        vi.useRealTimers();
      }
      expect(signals).toHaveLength(5);
      expect(signals.every((signal) => signal instanceof AbortSignal && signal.aborted)).toBe(true);
      expect(fake.held.size).toBe(0);
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
      // The node answers every read late, covering the sale: nothing restarts.
      for (const answer of answers) answer(encodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", result: PRICE }));
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(r.sends()).toHaveLength(0);
      expect(onSigned).not.toHaveBeenCalled();
    });

    describe("a sale of no MANA", () => {
      it("needs no allowance: with none at all, the accept reaches the wallet once", async () => {
        const r = covered();
        r.chain.allowances.set(ALLOWANCE, 0n);
        await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: 0n });
        expect(r.reads()).toBe(1);
        expect(r.sends().map((t) => marketCall((t.params![0] as { data: Hex }).data))).toEqual(["accept"]);
      });

      it("still reads no node behind the floor: such a read is no allowance of zero", async () => {
        const r = covered();
        r.chain.allowances.set(ALLOWANCE, 0n);
        localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ floor: "12" }));
        r.ctx.reader = { ...r.ctx.reader, blockNumber: async () => 11n };
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: 0n })).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
        expect(r.sends()).toHaveLength(0);
      });

      it("is stopped by a clearing this browser holds, before the wallet is asked", async () => {
        const r = covered();
        hold("reset");
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: 0n })).rejects.toMatchObject({ name: "DirectSaleHeldError", reason: "reset" });
        expect(r.sends()).toHaveLength(0);
      });

      it("takes a negative requirement for none: short, with nothing read or sent", async () => {
        const r = covered();
        await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: -1n })).rejects.toBeInstanceOf(AllowanceShortError);
        expect(r.reads()).toBe(0);
        expect(r.sends()).toHaveLength(0);
      });
    });

    it("passes on an error from under its lock as it is: never asks again, nor reads or runs the sale twice", async () => {
      const r = covered();
      const seen = watched(r);
      const inside = new GrantInProgressElsewhereError();
      const onSigned = vi.fn(() => {
        throw inside;
      });
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE, onSigned })).rejects.toBe(inside);
      expect(seen.asks()).toBe(1);
      expect(onSigned).toHaveBeenCalledTimes(1);
      expect(r.reads()).toBe(1);
      expect(r.sends()).toHaveLength(0);
    });

    it("a browser with no Web Locks sends nothing for it", async () => {
      const r = covered();
      r.ctx.locks = null;
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toMatchObject({ name: "DirectSaleHeldError", reason: "unlocked" });
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    it("holds the lock until its receipt: no window's approval goes to the wallet while the sale's prompt is open", async () => {
      const r = covered();
      r.wallet.next = "hold";
      const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      await vi.waitFor(() => expect(r.sends()).toHaveLength(1));
      const other = grantDirect({ auth: AUTH, cap: 2n * PRICE, provider: r.wallet, account: BUYER, walletKind: "web3", reader: r.chain, review: reviewAttempt(), wait: r.ctx.wait, locks: r.ctx.locks });
      await expect(other).rejects.toBeInstanceOf(GrantInProgressElsewhereError);
      expect(r.sends()).toHaveLength(1);
      r.wallet.release();
      await sale;
      expect(r.sends().map((t) => marketCall((t.params![0] as { data: Hex }).data))).toEqual(["accept"]);
    });

    it("reads its allowance no older than the block an approval this browser saw confirmed: a node behind it answers no read", async () => {
      const r = covered();
      localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ floor: "12" }));
      r.ctx.reader = { ...r.ctx.reader, blockNumber: async () => 11n };
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
      expect(r.reads()).toBe(0);
      expect(r.sends()).toHaveLength(0);
    });

    it("keeps its own receipt's block as that floor: the next sale reads nothing from a node behind it", async () => {
      const r = covered();
      r.chain.allowances.set(ALLOWANCE, 2n * PRICE);
      const base = r.ctx.reader;
      let head = 9n;
      r.ctx.reader = {
        ...base,
        blockNumber: async () => head,
        receipt: async (chainId, hash, signal) => {
          const got = await base.receipt(chainId, hash, signal);
          return got && { ...got, blockNumber: 9n };
        },
      };
      await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(localStorage.getItem(directGrantKey(AUTH, BUYER))).toBe(JSON.stringify({ floor: "9" }));
      head = 8n;
      const reads = r.reads();
      await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toBeInstanceOf(SaleAllowanceUnreadError);
      expect(r.reads()).toBe(reads);
      expect(r.sends()).toHaveLength(1);
    });

    it("never moves that floor back for its own receipt in an older block", async () => {
      const r = covered();
      localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ floor: "12" }));
      const base = r.ctx.reader;
      r.ctx.reader = {
        ...base,
        blockNumber: async () => 12n,
        receipt: async (chainId, hash, signal) => {
          const got = await base.receipt(chainId, hash, signal);
          return got && { ...got, blockNumber: 9n };
        },
      };
      await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
      expect(localStorage.getItem(directGrantKey(AUTH, BUYER))).toBe(JSON.stringify({ floor: "12" }));
    });
  });

  it("after its step's approval, at Ethereum MANA for the marketplace and exactly its cap, the accept leaves from the wallet", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    const auth = { kind: AuthorizationKind.Allowance, contractAddress: ETH_MANA, spenderAddress: ETH_MARKET.address.toLowerCase(), chainId: CHAIN.ETHEREUM } as const;
    await grantDirect({ auth, cap: PRICE, provider: r.wallet, account: BUYER, walletKind: "web3", reader: r.chain, review: reviewAttempt(), wait: r.ctx.wait, locks: createFakeLocks() });
    await acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
    expect(r.wallet.sent.map((t) => t.to.toLowerCase())).toEqual([ETH_MANA, ETH_MARKET.address.toLowerCase()]);
    const approve = decodeFunctionData({ abi: ERC20_ABI, data: r.wallet.sent[0]!.data });
    expect(approve.functionName).toBe("approve");
    expect(approve.args).toEqual([expect.stringMatching(new RegExp(ETH_MARKET.address.slice(2), "i")), PRICE]);
    expect(marketCall(r.wallet.sent[1]!.data)).toBe("accept");
    expect(r.signatures()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it.each([
    { who: "a managed wallet", walletKind: "managed" as const },
    { who: "a wallet of no known kind", walletKind: null },
    { who: "a relay-only caller, even with a web3 wallet", walletKind: "web3" as const, relayOnly: true },
  ])("$who sends nothing for it, not even its approval: refused before the chain is read", async ({ walletKind, relayOnly }) => {
    const r = rail({ chainId: CHAIN.ETHEREUM, walletKind, relayOnly });
    const sale = acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE });
    await expect(sale).rejects.toSatisfy(isNoSender);
    expect(r.wallet.requests).toHaveLength(0);
    expect(r.chain.calls).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("with the relay off, a managed wallet still sends nothing for it", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM, walletKind: "managed", gasless: false });
    await expect(acceptPayingMana(r.ctx, { trades: [ethereumTrade()], requiredManaWei: PRICE })).rejects.toSatisfy(isNoSender);
    expect(r.wallet.requests).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });
});

describe("the deployment's own chain keeps the relay", () => {
  it("a Polygon sale on a Polygon deployment is signed as a meta-transaction and relayed, the wallet sending nothing", async () => {
    const r = rail({ chainId: CHAIN.POLYGON });
    r.chain.allowances.set(`${CHAIN.POLYGON}:${BUYER}:${POLYGON_MARKET}`, PRICE);
    await acceptPayingMana(r.ctx, { trades: [tradeOn(CHAIN.POLYGON, POLYGON_MARKET)], requiredManaWei: PRICE });
    expect(r.signatures()).toHaveLength(1);
    expect(r.relay.posts).toHaveLength(1);
    const [to, data] = (r.relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params;
    expect(to.toLowerCase()).toBe(POLYGON_MARKET);
    expect(marketCall(data)).toBe("executeMetaTransaction");
    expect(r.sends()).toHaveLength(0);
  });

  it("an Amoy sale on an Amoy deployment is relayed the same way", async () => {
    deployedOn(CHAIN.AMOY);
    const r = rail({ chainId: CHAIN.AMOY });
    r.chain.allowances.set(`${CHAIN.AMOY}:${BUYER}:${AMOY_MARKET.address.toLowerCase()}`, PRICE);
    await acceptPayingMana(r.ctx, { trades: [tradeOn(CHAIN.AMOY, AMOY_MARKET.address)], requiredManaWei: PRICE });
    expect(r.signatures()).toHaveLength(1);
    expect(r.relay.posts).toHaveLength(1);
    expect(r.sends()).toHaveLength(0);
  });
});

describe("a sale on the other deployment's chain", () => {
  it("a Polygon sale on an Amoy deployment is never relayed: a web3 wallet sends it, a managed one sends nothing", async () => {
    deployedOn(CHAIN.AMOY);
    const web3 = rail({ chainId: CHAIN.POLYGON });
    web3.chain.allowances.set(`${CHAIN.POLYGON}:${BUYER}:${POLYGON_MARKET}`, PRICE);
    await acceptPayingMana(web3.ctx, { trades: [tradeOn(CHAIN.POLYGON, POLYGON_MARKET)], requiredManaWei: PRICE });
    expect(web3.wallet.sent.map((t) => marketCall(t.data))).toEqual(["accept"]);
    expect(web3.signatures()).toHaveLength(0);
    expect(web3.relay.posts).toHaveLength(0);

    const managed = rail({ chainId: CHAIN.POLYGON, walletKind: "managed" });
    await expect(acceptPayingMana(managed.ctx, { trades: [tradeOn(CHAIN.POLYGON, POLYGON_MARKET)], requiredManaWei: PRICE })).rejects.toSatisfy(isNoSender);
    expect(managed.chain.calls).toHaveLength(0);
    expect(managed.wallet.requests).toHaveLength(0);
    expect(managed.relay.posts).toHaveLength(0);
  });

  it("an Amoy sale on a Polygon deployment is never relayed either", async () => {
    const r = rail({ chainId: CHAIN.AMOY });
    r.chain.allowances.set(`${CHAIN.AMOY}:${BUYER}:${AMOY_MARKET.address.toLowerCase()}`, PRICE);
    await acceptPayingMana(r.ctx, { trades: [tradeOn(CHAIN.AMOY, AMOY_MARKET.address)], requiredManaWei: PRICE });
    expect(r.wallet.sent.map((t) => marketCall(t.data))).toEqual(["accept"]);
    expect(r.signatures()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("a Polygon mint on an Amoy deployment: a web3 wallet sends the store's buy, a managed one nothing", async () => {
    deployedOn(CHAIN.AMOY);
    const store = requireContracts(CHAIN.POLYGON).collectionStore!.address.toLowerCase();
    const mint = { chainId: CHAIN.POLYGON, item: { collection: BOOK.collection, itemId: "7", priceWei: PRICE.toString() } } as const;
    const web3 = rail({ chainId: CHAIN.POLYGON });
    web3.chain.allowances.set(`${CHAIN.POLYGON}:${BUYER}:${store}`, PRICE);
    await mintPayingMana(web3.ctx, { mints: [mint], chainId: CHAIN.POLYGON });
    expect(web3.wallet.sent.map((t) => t.to.toLowerCase())).toEqual([store]);
    expect(web3.signatures()).toHaveLength(0);
    expect(web3.relay.posts).toHaveLength(0);

    const managed = rail({ chainId: CHAIN.POLYGON, walletKind: "managed" });
    await expect(mintPayingMana(managed.ctx, { mints: [mint], chainId: CHAIN.POLYGON })).rejects.toSatisfy(isNoSender);
    // Refused before its allowance is even read.
    expect(managed.chain.calls).toHaveLength(0);
    expect(managed.wallet.requests).toHaveLength(0);
    expect(managed.relay.posts).toHaveLength(0);
  });

  it("a Credits + MANA split there: a web3 wallet sends its useCredits itself, a managed one asks for no approval and sends nothing", async () => {
    deployedOn(CHAIN.AMOY);
    const manager = requireContracts(CHAIN.POLYGON).creditsManager!.address.toLowerCase();
    const credit = { id: `0x${"a1".repeat(32)}`, amount: MANA.toString(), availableAmount: MANA.toString(), expiresAt: 4_102_444_800, signature: `0x${"11".repeat(65)}` as Hex };
    const web3 = rail({ chainId: CHAIN.POLYGON });
    web3.chain.allowances.set(`${CHAIN.POLYGON}:${BUYER}:${manager}`, MANA);
    await buyWithCreditsAndMana(web3.ctx, { trade: tradeOn(CHAIN.POLYGON, POLYGON_MARKET), credits: [credit], manaGapWei: MANA });
    expect(web3.wallet.sent.map((t) => t.to.toLowerCase())).toEqual([manager]);
    expect(decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data: web3.wallet.sent[0]!.data }).functionName).toBe("useCredits");
    expect(web3.signatures()).toHaveLength(0);
    expect(web3.relay.posts).toHaveLength(0);

    const managed = rail({ chainId: CHAIN.POLYGON, walletKind: "managed" });
    const split = buyWithCreditsAndMana(managed.ctx, { trade: tradeOn(CHAIN.POLYGON, POLYGON_MARKET), credits: [credit], manaGapWei: MANA });
    await expect(split).rejects.toSatisfy(isNoSender);
    expect(managed.chain.calls).toHaveLength(0);
    expect(managed.wallet.requests).toHaveLength(0);
    expect(managed.relay.posts).toHaveLength(0);
  });
});

describe("approvals off the relay's chain", () => {
  const collectionApproval = { kind: AuthorizationKind.Approval, contractAddress: ETH_COLLECTION, spenderAddress: ETH_MARKET.address.toLowerCase(), chainId: CHAIN.ETHEREUM } as const;

  it("an Ethereum collection's approval goes from a web3 wallet, not as a relayed meta-transaction", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    await setAuthorization({ auth: collectionApproval, active: true, provider: r.wallet, account: BUYER, walletKind: "web3", reader: r.chain, relayerUrl: r.ctx.relayerUrl, fetchImpl: r.ctx.fetchImpl, review: reviewAttempt() });
    expect(r.wallet.sent).toHaveLength(1);
    expect(decodeFunctionData({ abi: ERC721_ABI, data: r.wallet.sent[0]!.data }).functionName).toBe("setApprovalForAll");
    expect(r.signatures()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("a managed wallet sends no Ethereum approval", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM, walletKind: "managed" });
    const grant = setAuthorization({ auth: collectionApproval, active: true, provider: r.wallet, account: BUYER, walletKind: "managed", reader: r.chain, relayerUrl: r.ctx.relayerUrl, fetchImpl: r.ctx.fetchImpl, review: reviewAttempt() });
    await expect(grant).rejects.toSatisfy(isNoSender);
    expect(r.wallet.requests).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });

  it("an exact MANA grant, which only the relay sends once, is unavailable on Ethereum: nothing is signed or sent", async () => {
    const r = rail({ chainId: CHAIN.ETHEREUM });
    const auth = { kind: AuthorizationKind.Allowance, contractAddress: ETH_MANA, spenderAddress: ETH_MARKET.address.toLowerCase(), chainId: CHAIN.ETHEREUM } as const;
    const grant = setAuthorization({ auth, active: true, amount: PRICE, provider: r.wallet, account: BUYER, walletKind: "web3", reader: r.chain, relayerUrl: r.ctx.relayerUrl, fetchImpl: r.ctx.fetchImpl, locks: createFakeLocks(), review: reviewAttempt() });
    await expect(grant).rejects.toBeInstanceOf(ExactGrantUnavailableError);
    expect(r.signatures()).toHaveLength(0);
    expect(r.sends()).toHaveLength(0);
    expect(r.relay.posts).toHaveLength(0);
  });
});
