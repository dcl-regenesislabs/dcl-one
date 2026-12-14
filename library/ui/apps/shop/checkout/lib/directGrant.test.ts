// @vitest-environment jsdom
// An Ethereum sale's own approval (grantDirect): exactly the most the sale can pull, from the buyer's wallet, never in
// full and never relayed, and never a second one while the first may still land (a late one could restore an allowance a
// sale has spent since).

import { reviewAttempt } from "@shop/model/review";
import { decodeFunctionData, type Hex } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ERC20_ABI } from "@shop/checkout/chain/abi";
import { directGrantKey } from "@shop/checkout/persistenceKeys";
import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import type { WalletKind } from "../../session";
import { requireContracts } from "../chain/contracts";
import { createRpcReader, type ChainReader } from "../chain/rpc";
import { isNoSender } from "../chain/sender";
import { TxRevertedError } from "../chain/wallet";
import { createFakeChain, createFakeLocks, createFakeRelay, createFakeWallet } from "../fakes";
import {
  AllowanceUnreadError,
  AuthorizationKind,
  DIRECT_GRANT_HOLD_MS,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  ExactGrantUnavailableError,
  GrantCancelledError,
  GrantInProgressElsewhereError,
  GrantNotRecordedError,
  grantDirect,
  type ShopAuthorization,
} from "./authorizations";

const MANA = 10n ** 18n;
const BUYER = BOOK.buyer.toLowerCase();
const ETH_MANA = requireContracts(CHAIN.ETHEREUM).mana.address.toLowerCase();
const ETH_MARKET = requireContracts(CHAIN.ETHEREUM).offChainMarketplaces[0]!.address.toLowerCase();
const AUTH: ShopAuthorization = { kind: AuthorizationKind.Allowance, contractAddress: ETH_MANA, spenderAddress: ETH_MARKET, chainId: CHAIN.ETHEREUM };
/** A 12 MANA sale at a USD-pegged price: the most it can pull is 2% more. */
const PRICE = 12n * MANA;
const CAP = 12_240_000_000_000_000_000n;
const ALLOWANCE = `${CHAIN.ETHEREUM}:${BUYER}:${ETH_MARKET}`;
const SIGNATURE_PROMPTS = new Set(["eth_signTypedData_v4", "eth_signTypedData", "eth_sign", "personal_sign"]);

/**
 * A wallet on Ethereum over the fake chain. `mines`: an approve it sends sets the allowance it decodes and gets a
 * successful receipt; without it, the send gets a hash and no receipt (still pending). Each send takes this account's next
 * nonce, and the chain shows it (`shows`, its sender and nonce) until `forget`; `mined` is the account's mined count.
 * `locks` is the browser's Web Locks, shared by every grant of this setup unless another is given.
 */
function setup(opts: { walletKind?: WalletKind; mines?: boolean; unreadable?: () => boolean; receiptsUnreadable?: () => boolean; countUnreadable?: () => boolean; locks?: LockManager | null; rpc?: RpcAnswer } = {}) {
  const chain = createFakeChain();
  const relay = createFakeRelay({ chain, chainId: CHAIN.ETHEREUM });
  const shown = new Map<string, { from: string; nonce: bigint; chainId: number | null }>();
  const state = { mined: 0n, shows: true };
  let n = 0;
  const wallet = createFakeWallet({
    chainId: CHAIN.ETHEREUM,
    onSend: (tx) => {
      const hash = `0x${(++n).toString(16).padStart(64, "0")}` as Hex;
      if (state.shows) shown.set(hash.toLowerCase(), { from: BUYER, nonce: BigInt(n - 1), chainId: CHAIN.ETHEREUM });
      if (opts.mines !== false) {
        const { args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
        chain.allowances.set(`${CHAIN.ETHEREUM}:${BUYER}:${String(args[0]).toLowerCase()}`, args[1] as bigint);
        chain.receipts.set(hash.toLowerCase(), "success");
        state.mined = BigInt(n);
      }
      return hash;
    },
  });
  const fakeReader: ChainReader = {
    call: (chainId, to, data, signal) => {
      if (opts.unreadable?.()) return Promise.reject(new Error("the RPC is down"));
      return chain.call(chainId, to, data, signal);
    },
    receipt: (chainId, hash, signal) => {
      if (opts.receiptsUnreadable?.()) return Promise.reject(new Error("the RPC is down"));
      return chain.receipt(chainId, hash, signal);
    },
    balance: (chainId, address, signal) => chain.balance(chainId, address, signal),
    code: (chainId, address, signal) => chain.code(chainId, address, signal),
    transactionSender: async (_chainId, hash) => shown.get(hash.toLowerCase()) ?? null,
    minedTransactionCount: async () => {
      if (opts.countUnreadable?.()) throw new Error("the RPC is down");
      return state.mined;
    },
  };
  const reader = opts.rpc ? overRpc(fakeReader, opts.rpc) : fakeReader;
  const locks = opts.locks === undefined ? createFakeLocks() : opts.locks;
  let clock = 0;
  const wait = {
    timeoutMs: 30,
    pollMs: 10,
    now: () => clock,
    sleep: async (ms: number) => {
      clock += ms;
    },
  };
  const grant = (review = reviewAttempt(), cap = CAP) =>
    grantDirect({ auth: AUTH, cap, provider: wallet, account: BUYER, walletKind: opts.walletKind ?? "web3", reader, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: relay.fetchImpl, review, wait, locks });
  const sends = () => wallet.requests.filter((r) => r.method === "eth_sendTransaction");
  const approvals = () =>
    wallet.sent.map((tx) => {
      const { functionName, args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
      return { to: tx.to.toLowerCase(), functionName, spender: String(args[0]).toLowerCase(), amount: args[1] as bigint };
    });
  /** The chain forgets every transaction it showed (as nodes do with a replaced one). */
  const forget = () => shown.clear();
  return { chain, relay, wallet, grant, sends, approvals, state, shown, forget, signatures: () => wallet.requests.filter((r) => SIGNATURE_PROMPTS.has(r.method)) };
}

const HASH = (n: number) => `0x${n.toString(16).padStart(64, "0")}`;

/** What the RPC answers a method in place of the chain, or undefined to let the chain answer. */
type RpcAnswer = (method: string, params: unknown[]) => unknown;

const hex = (n: bigint | number) => `0x${n.toString(16)}`;

/**
 * The production reader (`createRpcReader`, its JSON-RPC decoding included) over a transport the fake chain answers as
 * a node would, unless `answer` answers first.
 */
function overRpc(chain: ChainReader, answer: RpcAnswer): ChainReader {
  const fetchImpl = (async (url: string, init?: RequestInit) => {
    const chainId = Number(url.split("/").at(-1)) as typeof CHAIN.ETHEREUM;
    const { method, params } = JSON.parse(String(init?.body)) as { method: string; params: unknown[] };
    const forced = answer(method, params);
    const result = forced !== undefined ? forced : await nodeAnswer(chain, chainId, method, params);
    return new Response(JSON.stringify({ jsonrpc: "2.0", id: 1, result }));
  }) as unknown as typeof fetch;
  return createRpcReader({ url: (chainId) => `https://rpc.test/${chainId}`, fetchImpl });
}

async function nodeAnswer(chain: ChainReader, chainId: typeof CHAIN.ETHEREUM, method: string, params: unknown[]): Promise<unknown> {
  const [first] = params as [unknown];
  switch (method) {
    case "eth_call": {
      const { to, data } = first as { to: Hex; data: Hex };
      return chain.call(chainId, to, data);
    }
    case "eth_getTransactionReceipt": {
      const r = await chain.receipt(chainId, first as Hex);
      return r && { transactionHash: r.transactionHash, status: r.status === "success" ? "0x1" : "0x0", blockNumber: hex(r.blockNumber) };
    }
    case "eth_getTransactionByHash": {
      const tx = await chain.transactionSender!(chainId, first as Hex);
      return tx && { hash: first, from: tx.from, nonce: hex(tx.nonce), ...(tx.chainId === null ? {} : { chainId: hex(tx.chainId) }) };
    }
    case "eth_getTransactionCount":
      return hex(await chain.minedTransactionCount!(chainId, first as string));
    default:
      throw new Error(`unexpected ${method}`);
  }
}

const record = () => localStorage.getItem(directGrantKey(AUTH, BUYER));

/** Resolves once the wallet has been handed the approval: its prompt is open. */
async function handedOver(s: ReturnType<typeof setup>) {
  await vi.waitFor(() => expect(s.sends()).toHaveLength(1));
}

beforeEach(() => localStorage.clear());
afterEach(() => vi.useRealTimers());

describe("an Ethereum sale's own approval", () => {
  it("approves exactly the cap at Ethereum MANA for the marketplace, from the wallet: never relayed, never in full", async () => {
    const s = setup();
    await s.grant();
    expect(s.approvals()).toEqual([{ to: ETH_MANA, functionName: "approve", spender: ETH_MARKET, amount: CAP }]);
    expect(s.signatures()).toHaveLength(0);
    expect(s.relay.posts).toHaveLength(0);
    expect(record()).toBe(null);
  });

  it("asks for nothing when the allowance already covers the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.requests).toHaveLength(0);
  });

  it("grants up to the cap when the allowance covers the price but not a USD-pegged price's 2% more", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, PRICE);
    await s.grant();
    expect(s.approvals().map((a) => a.amount)).toEqual([CAP]);
  });

  it("sends nothing when the allowance can't be read", async () => {
    const s = setup({ unreadable: () => true });
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.wallet.requests).toHaveLength(0);
  });

  it("sends nothing from a managed wallet", async () => {
    const s = setup({ walletKind: "managed" });
    await expect(s.grant()).rejects.toSatisfy(isNoSender);
    expect(s.wallet.requests).toHaveLength(0);
  });
});

describe("its record", () => {
  it("sends nothing when this browser can't keep a record of it", async () => {
    const s = setup();
    const write = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    try {
      await expect(s.grant()).rejects.toBeInstanceOf(GrantNotRecordedError);
    } finally {
      write.mockRestore();
    }
    expect(s.sends()).toHaveLength(0);
  });

  it("sends nothing, and writes nothing over it, when the record can't be read", async () => {
    const s = setup();
    localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ at: 1, attempt: "held", hash: HASH(9) }));
    const read = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("SecurityError");
    });
    const write = vi.spyOn(Storage.prototype, "setItem");
    try {
      await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantRecordError);
      expect(write).not.toHaveBeenCalled();
    } finally {
      read.mockRestore();
      write.mockRestore();
    }
    expect(s.wallet.requests).toHaveLength(0);
    expect(JSON.parse(record()!)).toMatchObject({ attempt: "held", hash: HASH(9) });
  });

  it.each([
    ["not JSON", "{held"],
    ["no attempt", JSON.stringify({ at: 1 })],
    ["a hash that isn't one", JSON.stringify({ at: 1, attempt: "held", hash: "0x12" })],
    ["a nonce that isn't one", JSON.stringify({ at: 1, attempt: "held", hash: HASH(9), nonce: "-1" })],
    ["a nonce with no hash", JSON.stringify({ at: 1, attempt: "held", nonce: "3" })],
  ])("sends nothing, and leaves it, when the record is %s", async (_name, stored) => {
    const s = setup();
    localStorage.setItem(directGrantKey(AUTH, BUYER), stored);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantRecordError);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe(stored);
  });

  it("keeps holding when the hash can't be added to it: the record stays as it was handed over", async () => {
    const s = setup({ mines: false });
    const setItem = Storage.prototype.setItem;
    const write = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (value.includes('"hash"')) throw new Error("QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    } finally {
      write.mockRestore();
    }
    expect(JSON.parse(record()!)).not.toHaveProperty("hash");
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    expect(s.wallet.sent).toHaveLength(1);
  });
});

describe("its cancellation", () => {
  it("sends nothing and records nothing when the purchase ends before the wallet is asked", async () => {
    const s = setup();
    const review = reviewAttempt();
    review.revoke();
    await expect(s.grant(review)).rejects.toBeInstanceOf(GrantCancelledError);
    expect(s.sends()).toHaveLength(0);
    expect(record()).toBe(null);
    // Nothing holds the next one.
    await s.grant();
    expect(s.approvals()).toHaveLength(1);
  });

  it("keeps what the wallet does once it holds the prompt: the purchase ending then sends no second approval", async () => {
    const s = setup();
    s.wallet.next = "hold";
    const review = reviewAttempt();
    const first = s.grant(review);
    await handedOver(s);
    review.revoke();
    s.wallet.release();
    await first;
    // The wallet sent it after the purchase ended: its outcome stands, and covers the next one.
    expect(s.approvals().map((a) => a.amount)).toEqual([CAP]);
    await s.grant();
    expect(s.approvals()).toHaveLength(1);
  });
});

describe("two windows at once", () => {
  it.each([
    ["the same cap", CAP],
    ["another cap", PRICE],
  ])("sends one approval when both start together, for %s", async (_name, cap) => {
    const s = setup({ mines: false });
    const [a, b] = await Promise.allSettled([s.grant(), s.grant(reviewAttempt(), cap)]);
    expect(s.sends()).toHaveLength(1);
    expect([a, b].map((r) => r.status)).toEqual(["rejected", "rejected"]);
    expect([a, b].map((r) => (r as PromiseRejectedResult).reason.constructor)).toEqual(
      expect.arrayContaining([DirectGrantUnsettledError, GrantInProgressElsewhereError]),
    );
  });

  it("is refused while the first one's prompt is open, even for a purchase that ends meanwhile, and the first's outcome stands", async () => {
    const s = setup();
    s.wallet.next = "hold";
    const first = s.grant();
    await handedOver(s);
    const ended = reviewAttempt();
    ended.revoke();
    await expect(s.grant(ended)).rejects.toBeInstanceOf(GrantInProgressElsewhereError);
    await expect(s.grant()).rejects.toBeInstanceOf(GrantInProgressElsewhereError);
    expect(s.sends()).toHaveLength(1);
    s.wallet.release();
    await first;
    expect(record()).toBe(null);
    expect(s.approvals()).toHaveLength(1);
  });

  it("is refused by the first one's record once its lock is let go while it may still land", async () => {
    const locks = createFakeLocks();
    const s = setup({ mines: false, locks });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(locks.held.size).toBe(0);
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.sends()).toHaveLength(1);
  });

  it("sends nothing without Web Locks", async () => {
    const s = setup({ locks: null });
    await expect(s.grant()).rejects.toBeInstanceOf(ExactGrantUnavailableError);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe(null);
  });
});

describe("a second approval while the first may still land", () => {
  it("is refused after a wallet error that doesn't prove nothing was sent, however long after", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const s = setup({ mines: false });
    // Sent, then the wallet disconnected before handing back its hash.
    s.wallet.next = "lost";
    const first = s.grant();
    await expect(first).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    await expect(first).rejects.toMatchObject({ sent: false });
    expect(s.wallet.sent).toHaveLength(1);
    await expect(s.grant()).rejects.toMatchObject({ state: "prompt" });
    // Past the longest a wallet keeps a prompt the buyer is told something else, and nothing more goes out: a day, a reload.
    vi.setSystemTime(Date.now() + DIRECT_GRANT_HOLD_MS + 1);
    await expect(s.grant()).rejects.toMatchObject({ state: "unknown" });
    vi.setSystemTime(Date.now() + 24 * 60 * 60_000);
    await expect(setup({ mines: false }).grant()).rejects.toMatchObject({ state: "unknown" });
    expect(s.wallet.sent).toHaveLength(1);
    // An allowance that covers the cap is used as it is, with nothing sent.
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("goes out after the buyer turned the first one down in the wallet", async () => {
    const s = setup();
    s.wallet.next = "reject";
    await expect(s.grant()).rejects.toMatchObject({ code: 4001 });
    expect(record()).toBe(null);
    await s.grant();
    expect(s.approvals()).toHaveLength(1);
  });

  it("is refused while a sent one has no receipt; once it mined, the next purchase's goes out", async () => {
    const s = setup({ mines: false });
    const first = s.grant();
    await expect(first).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    await expect(first).rejects.toMatchObject({ sent: true });
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1), nonce: "0" });
    const refused = s.grant();
    await expect(refused).rejects.toBeInstanceOf(DirectGrantInFlightError);
    await expect(refused).rejects.toThrow("still confirming");
    expect(s.wallet.sent).toHaveLength(1);
    // It mines: the allowance covers the cap, and nothing more goes out.
    s.chain.receipts.set(HASH(1), "success");
    s.state.mined = 1n;
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    // The sale spends it; the next purchase's approval goes out, its receipt having released the first.
    s.chain.allowances.set(ALLOWANCE, 0n);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(2) });
  });

  it("says a confirmed revert as it is, and goes out again once that receipt is read", async () => {
    const s = setup({ mines: false });
    s.wallet.next = "hold";
    const first = s.grant();
    await handedOver(s);
    s.chain.receipts.set(HASH(1), "reverted");
    s.wallet.release();
    await expect(first).rejects.toBeInstanceOf(TxRevertedError);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it("is refused when the sent one's receipt can't be read, even though it mined", async () => {
    let down = false;
    const s = setup({ mines: false, receiptsUnreadable: () => down });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.chain.receipts.set(HASH(1), "reverted");
    down = true;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("says its first failure is unknown when the receipt can't be read after it was sent", async () => {
    const s = setup({ mines: false, receiptsUnreadable: () => true });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true });
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
  });
});

describe("a sent one replaced in the wallet", () => {
  it("holds while this account's mined nonce is the one it was sent at, and goes once it is past it (a cancel)", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    // The wallet's cancel replaces it at its nonce; nodes then forget it, and it never gets a receipt.
    s.forget();
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    s.state.mined = 1n;
    // A reload: nothing but the record carries over.
    const after = setup({ mines: false });
    after.state.mined = 1n;
    await expect(after.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(1);
    expect(after.wallet.sent).toHaveLength(1);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1), nonce: "0" });
  });

  it("uses a sped-up approval as it is, and releases the original by its nonce for the next purchase", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    // The speed-up mined at its nonce and set the allowance: the original never gets a receipt.
    s.forget();
    s.state.mined = 1n;
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    s.chain.allowances.set(ALLOWANCE, 0n);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it("keeps the nonce the chain shows later, and releases by it once the chain forgot the transaction", async () => {
    const s = setup({ mines: false });
    s.state.shows = false;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).not.toHaveProperty("nonce");
    s.shown.set(HASH(1), { from: BUYER, nonce: 0n, chainId: CHAIN.ETHEREUM });
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
    s.forget();
    s.state.mined = 1n;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it.each([
    ["the chain never showed it", null],
    ["it shows another sender", { from: "0x00000000000000000000000000000000000000aa", nonce: 0n, chainId: CHAIN.ETHEREUM }],
    ["it shows another chain", { from: BUYER, nonce: 0n, chainId: CHAIN.POLYGON }],
  ])("holds whatever the mined nonce when %s", async (_name, shows) => {
    const s = setup({ mines: false });
    s.state.shows = false;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    if (shows) s.shown.set(HASH(1), shows);
    s.state.mined = 5n;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("holds when the mined nonce can't be read", async () => {
    let down = false;
    const s = setup({ mines: false, countUnreadable: () => down });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.forget();
    s.state.mined = 1n;
    down = true;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    down = false;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });
});

describe("what the RPC answers", () => {
  const sender = (nonce: unknown, chainId: unknown = "0x1") => (method: string, params: unknown[]) =>
    method === "eth_getTransactionByHash" ? { hash: params[0], from: BUYER, nonce, chainId } : undefined;

  it("holds through the real reader on a well-formed node, and releases by a nonce of zero once the count passes it", async () => {
    const s = setup({ mines: false, rpc: () => undefined });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true });
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1), nonce: "0" });
    s.forget();
    // Equal: nonce 0 not used yet.
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    s.state.mined = 1n;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it.each([
    ["empty", ""],
    ["negative", "-0x1"],
    ["bare", "0x"],
    ["a number", 7],
    ["missing", undefined],
  ])("binds no nonce the node answers %s: the approval stays held, and none is recorded", async (_name, nonce) => {
    const s = setup({ mines: false, rpc: sender(nonce) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.state.mined = 7n;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(JSON.parse(record()!)).not.toHaveProperty("nonce");
    expect(s.wallet.sent).toHaveLength(1);
  });

  it.each([
    ["not hex", "0xzz"],
    ["empty", ""],
    ["a number", 1],
    ["a boolean", true],
  ])("binds nothing to a chain id the node answers %s, rather than reading it as none", async (_name, chainId) => {
    const s = setup({ mines: false, rpc: sender("0x0", chainId) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.state.mined = 7n;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(JSON.parse(record()!)).not.toHaveProperty("nonce");
    expect(s.wallet.sent).toHaveLength(1);
  });

  it.each([
    ["a boolean", true],
    ["empty", ""],
    ["negative", "-0x8"],
    ["a number", 8],
  ])("takes a count the node answers %s for no count: the approval stays held", async (_name, count) => {
    let bad = false;
    const s = setup({ mines: false, rpc: (method) => (bad && method === "eth_getTransactionCount" ? count : undefined) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
    s.forget();
    s.state.mined = 1n;
    bad = true;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    bad = false;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it.each([
    ["another transaction's", () => ({ transactionHash: HASH(87), status: "0x1", blockNumber: "0x7" })],
    ["one with no hash", () => ({ status: "0x1", blockNumber: "0x7" })],
    ["one with no block", (hash: string) => ({ transactionHash: hash, status: "0x1", blockNumber: null })],
    ["one with an empty block", (hash: string) => ({ transactionHash: hash, status: "0x1", blockNumber: "" })],
    ["one with no status", (hash: string) => ({ transactionHash: hash, blockNumber: "0x7" })],
    ["one whose status is neither", (hash: string) => ({ transactionHash: hash, status: "0x2", blockNumber: "0x7" })],
  ])("takes %s receipt for none, waiting and on the next attempt: no purchase goes on and nothing more is sent", async (_name, receipt) => {
    const s = setup({ mines: false, rpc: (method, params) => (method === "eth_getTransactionReceipt" ? receipt(params[0] as string) : undefined) });
    // The first wait reads it: no success, and an outcome it can't know.
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true });
    // The next attempt reads it again: still held.
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1) });
  });

  it("goes on once this transaction's own receipt says it mined", async () => {
    const s = setup({ rpc: () => undefined });
    await s.grant();
    expect(s.approvals().map((a) => a.amount)).toEqual([CAP]);
    expect(record()).toBe(null);
  });

  it("says this transaction's own reverted receipt as it is, and releases it on the next attempt", async () => {
    const s = setup({ mines: false, rpc: () => undefined });
    s.wallet.next = "hold";
    const first = s.grant();
    await handedOver(s);
    s.chain.receipts.set(HASH(1), "reverted");
    s.wallet.release();
    await expect(first).rejects.toBeInstanceOf(TxRevertedError);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });
});
