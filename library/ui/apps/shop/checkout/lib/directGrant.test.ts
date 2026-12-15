// @vitest-environment jsdom
// An Ethereum sale's own approval (grantDirect): exactly the most the sale can pull, from the buyer's wallet, never in
// full and never relayed, and never a second one while the first may still land (a late one could restore an allowance a
// sale has spent since).

import { reviewAttempt } from "@shop/model/review";
import { decodeFunctionData, encodeFunctionResult, type Hex } from "viem";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ERC20_ABI } from "@shop/checkout/chain/abi";
import { directGrantKey } from "@shop/checkout/persistenceKeys";
import { CHAIN } from "@shop/model/chain";
import { BOOK } from "@shop/payment/fixtures";
import type { WalletKind } from "../../session";
import { requireContracts } from "../chain/contracts";
import { createRpcReader, type ChainReader } from "../chain/rpc";
import { isNoSender } from "../chain/sender";
import { RefusedBeforeWallet, TxRevertedError } from "../chain/wallet";
import { createFakeChain, createFakeLocks, createFakeRelay, createFakeWallet } from "../fakes";
import {
  AuthorizationKind,
  encodeAuthorizationCall,
  ExactGrantUnavailableError,
  GrantCancelledError,
  GrantInProgressElsewhereError,
  GrantNotRecordedError,
  type ShopAuthorization,
} from "./authorizations";
import {
  AllowanceUnreadError,
  DIRECT_GRANT_HOLD_MS,
  DirectGrantInFlightError,
  DirectGrantRecordError,
  DirectGrantUnsettledError,
  grantDirect,
  NetworkFeeError,
  type DirectGrantLeg,
  type NonceLookup,
} from "./directGrant";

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

type Sender = { from: string; nonce: bigint; chainId: number | null };

/**
 * A wallet on Ethereum over the fake chain. `mines`: an approve it sends mines, setting the allowance it decodes, with a
 * successful receipt, unless it changes one allowance other than zero into another: Ethereum's MANA (zeppelin-solidity
 * 1.2.0's StandardToken) reverts that, leaving the allowance as it was (`zeroFirst: false` lifts the rule). Without
 * `mines`, the send gets a hash and no receipt (still pending). Each send takes this account's next nonce, and the chain
 * shows it (`shows`, its sender and nonce) until `forget`; `mined` is the account's mined count. `hashes`: what the wallet
 * answers in place of the hash. `sender`: what a nonce read answers in place of the chain (undefined lets the chain
 * answer). `wait: "real"` waits for receipts in real time (200 ms, every 20 ms). `locks` is the browser's Web Locks, shared
 * by every grant of this setup unless another is given. Receipts are in block `state.block`, and none is shown for a
 * hash in `state.hidden`; the node answering reads says its newest block is `state.head()` (that block unless set). While
 * `state.stale` is set, an allowance read at "latest" answers that (a node behind the receipt). One pinned to a block
 * answers `state.at(block)` when set, else the chain as it is, and the mined count as of a block is `state.countAt(block)`
 * when set, else `state.mined`. `pins: false` leaves the reader without `blockNumber` and `callAt`, `counts: false` without
 * `minedTransactionCount`.
 */
function setup(
  opts: {
    walletKind?: WalletKind;
    mines?: boolean;
    zeroFirst?: boolean;
    unreadable?: () => boolean;
    receiptsUnreadable?: () => boolean;
    countUnreadable?: () => boolean;
    locks?: LockManager | null;
    rpc?: RpcAnswer;
    hashes?: (hash: Hex) => unknown;
    sender?: (hash: string, call: number) => Promise<Sender | null> | undefined;
    wait?: "real";
    pins?: false;
    counts?: false;
    /** What the allowance read at "latest" answers in place of the chain, given the signal it was asked with. */
    latest?: (signal?: AbortSignal) => Promise<Hex>;
  } = {},
) {
  const chain = createFakeChain();
  const relay = createFakeRelay({ chain, chainId: CHAIN.ETHEREUM });
  const shown = new Map<string, Sender>();
  const state = {
    mined: 0n,
    shows: true,
    block: 1n,
    hidden: new Set<string>(),
    head: null as (() => bigint) | null,
    stale: null as bigint | null,
    at: null as ((block: bigint) => bigint) | null,
    countAt: null as ((block: bigint) => bigint) | null,
    /** What each network fee read answers in place of the chain (`chain.fees`), given the block it was asked as of. */
    fee: null as null | { balance?: (block: bigint) => Promise<bigint>; gas?: (block: bigint) => Promise<bigint>; price?: () => Promise<bigint> },
  };
  /** The hashes each receipt and nonce read asked about, in order; the blocks each pinned read and count asked for. */
  const reads = { receipts: [] as string[], senders: [] as string[], pinned: [] as bigint[], counted: [] as bigint[], fees: [] as string[] };
  let n = 0;
  const wallet = createFakeWallet({
    chainId: CHAIN.ETHEREUM,
    onSend: (tx) => {
      const hash = `0x${(++n).toString(16).padStart(64, "0")}` as Hex;
      if (state.shows) shown.set(hash.toLowerCase(), { from: BUYER, nonce: BigInt(n - 1), chainId: CHAIN.ETHEREUM });
      if (opts.mines !== false) {
        const { args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
        const key = `${CHAIN.ETHEREUM}:${BUYER}:${String(args[0]).toLowerCase()}`;
        const refused = opts.zeroFirst !== false && (args[1] as bigint) !== 0n && (chain.allowances.get(key) ?? 0n) !== 0n;
        if (!refused) chain.allowances.set(key, args[1] as bigint);
        chain.receipts.set(hash.toLowerCase(), refused ? "reverted" : "success");
        state.mined = BigInt(n);
      }
      return (opts.hashes ? opts.hashes(hash) : hash) as Hex;
    },
  });
  const fakeReader: ChainReader = {
    call: (chainId, to, data, signal) => {
      if (opts.unreadable?.()) return Promise.reject(new Error("the RPC is down"));
      if (opts.latest && data.startsWith("0xdd62ed3e")) return opts.latest(signal);
      if (state.stale !== null && data.startsWith("0xdd62ed3e")) return Promise.resolve(encodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", result: state.stale }));
      return chain.call(chainId, to, data, signal);
    },
    callAt: (chainId, to, data, block, signal) => {
      reads.pinned.push(block);
      if (opts.unreadable?.()) return Promise.reject(new Error("the RPC is down"));
      if (state.at && data.startsWith("0xdd62ed3e")) return Promise.resolve(encodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", result: state.at(block) }));
      return chain.call(chainId, to, data, signal);
    },
    blockNumber: async () => (state.head ? state.head() : state.block),
    receipt: async (chainId, hash, signal) => {
      reads.receipts.push(hash);
      if (opts.receiptsUnreadable?.()) throw new Error("the RPC is down");
      if (state.hidden.has(hash.toLowerCase())) return null;
      const receipt = await chain.receipt(chainId, hash, signal);
      return receipt && { ...receipt, blockNumber: state.block };
    },
    balance: (chainId, address, signal) => chain.balance(chainId, address, signal),
    // The network fee reads, each logged as `${method} ${block}` (the estimate with the call it was for).
    balanceAt: (chainId, address, block, signal) => {
      reads.fees.push(`balance ${address} ${block}`);
      return state.fee?.balance ? state.fee.balance(block) : chain.balanceAt!(chainId, address, block, signal);
    },
    estimateGasAt: (chainId, tx, block, signal) => {
      reads.fees.push(`estimate ${tx.from} ${tx.to} ${tx.data} ${block}`);
      return state.fee?.gas ? state.fee.gas(block) : chain.estimateGasAt!(chainId, tx, block, signal);
    },
    gasPrice: (chainId, signal) => {
      reads.fees.push("price");
      return state.fee?.price ? state.fee.price() : chain.gasPrice!(chainId, signal);
    },
    code: (chainId, address, signal) => chain.code(chainId, address, signal),
    transactionSender: (_chainId, hash) => {
      reads.senders.push(hash);
      return opts.sender?.(hash, reads.senders.length) ?? Promise.resolve(shown.get(hash.toLowerCase()) ?? null);
    },
    minedTransactionCount: async (_chainId, _address, block) => {
      reads.counted.push(block);
      if (opts.countUnreadable?.()) throw new Error("the RPC is down");
      return state.countAt ? state.countAt(block) : state.mined;
    },
  };
  // A host's reader that can't read as of a block (`pins: false`), or has no mined count (`counts: false`).
  if (opts.pins === false) {
    delete fakeReader.blockNumber;
    delete fakeReader.callAt;
  }
  if (opts.counts === false) delete fakeReader.minedTransactionCount;
  const reader = opts.rpc ? overRpc(fakeReader, opts.rpc) : fakeReader;
  const locks = opts.locks === undefined ? createFakeLocks() : opts.locks;
  let clock = 0;
  const wait =
    opts.wait === "real"
      ? { timeoutMs: 200, pollMs: 20 }
      : {
          timeoutMs: 30,
          pollMs: 10,
          now: () => clock,
          sleep: async (ms: number) => {
            clock += ms;
          },
        };
  /** The approvals each grant told it was about to ask for, in order. */
  const legs: DirectGrantLeg[] = [];
  const grant = (review = reviewAttempt(), cap = CAP, extra: { onLeg?: (leg: DirectGrantLeg) => void; onCleared?: () => void; lookup?: Partial<NonceLookup> } = {}) =>
    grantDirect({
      auth: AUTH,
      cap,
      provider: wallet,
      account: BUYER,
      walletKind: opts.walletKind ?? "web3",
      reader,
      relayerUrl: "https://node.test/transactions-api/v1",
      fetchImpl: relay.fetchImpl,
      review,
      wait,
      locks,
      lookup: { everyMs: 5, forMs: 1_000, readMs: 20, ...extra.lookup },
      onLeg: (leg) => {
        legs.push(leg);
        extra.onLeg?.(leg);
      },
      onCleared: extra.onCleared,
    });
  const sends = () => wallet.requests.filter((r) => r.method === "eth_sendTransaction");
  const approvals = () =>
    wallet.sent.map((tx) => {
      const { functionName, args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
      return { to: tx.to.toLowerCase(), functionName, spender: String(args[0]).toLowerCase(), amount: args[1] as bigint };
    });
  /** The chain forgets every transaction it showed (as nodes do with a replaced one). */
  const forget = () => shown.clear();
  /** From here on, the reader can't read as of a block (as `pins: false`), once an approval went out with one that could. */
  const unpin = () => {
    delete fakeReader.blockNumber;
    delete fakeReader.callAt;
  };
  /** The reader has no such fee read (a host's reader that never had it). */
  const without = (read: "balanceAt" | "estimateGasAt" | "gasPrice") => {
    delete fakeReader[read];
  };
  return { chain, relay, wallet, grant, sends, approvals, state, shown, forget, reads, legs, unpin, without, now: () => clock, signatures: () => wallet.requests.filter((r) => SIGNATURE_PROMPTS.has(r.method)) };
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
      const block = params[1];
      return block === "latest" ? chain.call(chainId, to, data) : chain.callAt!(chainId, to, data, BigInt(block as string));
    }
    case "eth_blockNumber":
      return hex(await chain.blockNumber!(chainId));
    case "eth_getTransactionReceipt": {
      const r = await chain.receipt(chainId, first as Hex);
      return r && { transactionHash: r.transactionHash, status: r.status === "success" ? "0x1" : "0x0", blockNumber: hex(r.blockNumber) };
    }
    case "eth_getTransactionByHash": {
      const tx = await chain.transactionSender!(chainId, first as Hex);
      return tx && { hash: first, from: tx.from, nonce: hex(tx.nonce), ...(tx.chainId === null ? {} : { chainId: hex(tx.chainId) }) };
    }
    case "eth_getTransactionCount":
      return hex(await chain.minedTransactionCount!(chainId, first as string, BigInt(params[1] as string)));
    case "eth_getBalance":
      return hex(params[1] === "latest" ? await chain.balance(chainId, first as string) : await chain.balanceAt!(chainId, first as string, BigInt(params[1] as string)));
    case "eth_estimateGas":
      return hex(await chain.estimateGasAt!(chainId, first as { from: string; to: string; data: Hex }, BigInt(params[1] as string)));
    case "eth_gasPrice":
      return hex(await chain.gasPrice!(chainId));
    default:
      throw new Error(`unexpected ${method}`);
  }
}

const record = () => localStorage.getItem(directGrantKey(AUTH, BUYER));
/** The record once nothing is held: the newest block an approval of this scope was confirmed at, kept as its floor. */
const settled = (floor: bigint) => JSON.stringify({ floor: floor.toString() });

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
    expect(record()).toBe(settled(1n));
  });

  it("asks for nothing when the allowance already covers the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.requests).toHaveLength(0);
  });

  it("grants up to the cap when the allowance covers the price but not a USD-pegged price's 2% more: cleared first, then the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, PRICE);
    await s.grant();
    expect(s.approvals()).toEqual([
      { to: ETH_MANA, functionName: "approve", spender: ETH_MARKET, amount: 0n },
      { to: ETH_MANA, functionName: "approve", spender: ETH_MARKET, amount: CAP },
    ]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
  });

  it("sends nothing when the allowance can't be read: with no floor, one read at latest, as it always was", async () => {
    let reads = 0;
    const s = setup({
      unreadable: () => {
        reads++;
        return true;
      },
    });
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(reads).toBe(1);
    expect(s.now()).toBe(0);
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

  it.each([
    ["a read of it throws", "read"],
    ["the page can't reach it", "page"],
  ] as const)("sends nothing, and writes nothing over it, when storage holding a clearing can no longer be read: %s", async (_name, how) => {
    const s = setup();
    localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ at: 1, attempt: "held", leg: "reset", hash: HASH(9) }));
    const read =
      how === "read"
        ? vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
            throw new DOMException("The operation is insecure.", "SecurityError");
          })
        : vi.spyOn(window, "localStorage", "get").mockImplementation(() => {
            throw new DOMException("The operation is insecure.", "SecurityError");
          });
    const write = vi.spyOn(Storage.prototype, "setItem");
    try {
      await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantRecordError", reason: "storage", message: "This browser couldn't read this site's storage, where it keeps track of your earlier MANA approvals, so no new approval was sent. Check that your browser lets this site store data, then try again." });
      expect(write).not.toHaveBeenCalled();
    } finally {
      read.mockRestore();
      write.mockRestore();
    }
    expect(s.wallet.requests).toHaveLength(0);
    expect(JSON.parse(record()!)).toMatchObject({ attempt: "held", leg: "reset", hash: HASH(9) });
  });

  it.each([
    ["not JSON", "{held"],
    ["no attempt", JSON.stringify({ at: 1, leg: "cap" })],
    ["no leg", JSON.stringify({ at: 1, attempt: "held", hash: HASH(9) })],
    ["a leg that isn't one", JSON.stringify({ at: 1, attempt: "held", leg: "approve", hash: HASH(9) })],
    ["a hash that isn't one", JSON.stringify({ at: 1, attempt: "held", leg: "cap", hash: "0x12" })],
    ["a nonce that isn't one", JSON.stringify({ at: 1, attempt: "held", leg: "cap", hash: HASH(9), nonce: "-1" })],
    ["a nonce with no hash", JSON.stringify({ at: 1, attempt: "held", leg: "cap", nonce: "3" })],
  ])("sends nothing, and leaves it, when the record is %s", async (_name, stored) => {
    const s = setup();
    localStorage.setItem(directGrantKey(AUTH, BUYER), stored);
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantRecordError", reason: "malformed", message: "This browser's record of an earlier MANA approval couldn't be read, so no new approval was sent." });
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
    expect(record()).toBe(settled(1n));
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
    await expect(refused).rejects.toThrow("can't tell yet how it ended, so it won't send another one");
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

  it("reads the allowance again once the held one is released: one that mined meanwhile is used as it is", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    // It mines while the next attempt reads its receipt, after that attempt read the allowance short.
    const receipt = s.chain.receipt;
    s.chain.receipt = (chainId, hash, signal) => {
      s.chain.receipts.set(HASH(1), "success");
      s.chain.allowances.set(ALLOWANCE, CAP);
      return receipt(chainId, hash, signal);
    };
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    expect(record()).toBe(settled(1n));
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

  it("reads the allowance again once its nonce releases it: a speed-up that mined meanwhile is used as it is", async () => {
    let onCount = () => {};
    const s = setup({ mines: false, countUnreadable: () => (onCount(), false) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.forget();
    // It mines while the next attempt reads the count, after that attempt read the allowance short.
    onCount = () => {
      s.state.mined = 1n;
      s.chain.allowances.set(ALLOWANCE, CAP);
    };
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    expect(record()).toBe(settled(1n));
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

  it("sends nothing, and keeps the record, while the mined nonce can't be read: five tries, each at a new head", async () => {
    let down = false;
    const s = setup({ mines: false, countUnreadable: () => down });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.forget();
    s.state.mined = 1n;
    down = true;
    let head = 20n;
    s.state.head = () => head++;
    const before = s.now();
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.reads.counted).toEqual([20n, 21n, 22n, 23n, 24n]);
    expect(s.reads.pinned).toEqual([]);
    expect(s.now() - before).toBe(4_000);
    expect(s.wallet.sent).toHaveLength(1);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1), nonce: "0" });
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
  ])("takes a count the node answers %s for no count: nothing is sent and the record stays", async (_name, count) => {
    let bad = false;
    const s = setup({ mines: false, rpc: (method) => (bad && method === "eth_getTransactionCount" ? count : undefined) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
    s.forget();
    s.state.mined = 1n;
    bad = true;
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.wallet.sent).toHaveLength(1);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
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
    expect(record()).toBe(settled(1n));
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

describe("an allowance short of the cap but not zero (Ethereum's MANA changes no allowance into another but zero)", () => {
  const SHORT = 5n * MANA;
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);

  it("clears it, then approves exactly the cap: two sends, in that order, at Ethereum MANA for the marketplace", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, SHORT);
    await s.grant();
    expect(s.approvals()).toEqual([
      { to: ETH_MANA, functionName: "approve", spender: ETH_MARKET, amount: 0n },
      { to: ETH_MANA, functionName: "approve", spender: ETH_MARKET, amount: CAP },
    ]);
    expect(s.legs).toEqual(["reset", "cap"]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
    expect(record()).toBe(settled(1n));
  });

  it("clears what a USD-pegged sale left unspent before the next purchase's cap", async () => {
    const s = setup();
    await s.grant();
    // The sale pulled its MANA, leaving the 2% it didn't need.
    s.chain.allowances.set(ALLOWANCE, CAP - PRICE);
    await s.grant();
    expect(amounts(s)).toEqual([CAP, 0n, CAP]);
    expect(s.legs).toEqual(["cap", "reset", "cap"]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
  });

  it("asks for one approval when it is zero, and none when it covers the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 0n);
    await s.grant();
    expect(amounts(s)).toEqual([CAP]);
    await s.grant();
    expect(amounts(s)).toEqual([CAP]);
    expect(s.legs).toEqual(["cap"]);
  });

  it("sends no cap when the clearing is turned down, and nothing holds the next try", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, SHORT);
    s.wallet.next = "reject";
    await expect(s.grant()).rejects.toMatchObject({ code: 4001 });
    expect(amounts(s)).toEqual([]);
    expect(record()).toBe(null);
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
  });

  it("sends no cap when the clearing reverts", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    s.wallet.next = "hold";
    const first = s.grant();
    await handedOver(s);
    s.chain.receipts.set(HASH(1), "reverted");
    s.wallet.release();
    await expect(first).rejects.toBeInstanceOf(TxRevertedError);
    expect(amounts(s)).toEqual([0n]);
  });

  it("sends no cap while the clearing's outcome isn't known, and says it was the clearing", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true, leg: "reset" });
    expect(amounts(s)).toEqual([0n]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "reset", hash: HASH(1) });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent", leg: "reset" });
    expect(amounts(s)).toEqual([0n]);
  });

  it("holds a clearing whose wallet answer was lost, as any approval", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    s.wallet.next = "lost";
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: false, leg: "reset" });
    await expect(s.grant()).rejects.toMatchObject({ state: "prompt", leg: "reset" });
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("sends no cap once the purchase ends between the two prompts: the clearing stands, and the next try sends only the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, SHORT);
    s.wallet.next = "hold";
    const review = reviewAttempt();
    const first = s.grant(review);
    await handedOver(s);
    review.revoke();
    s.wallet.release();
    await expect(first).rejects.toBeInstanceOf(GrantCancelledError);
    expect(amounts(s)).toEqual([0n]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(0n);
    expect(record()).toBe(settled(1n));
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
  });

  it("keeps a clearing still pending across a reload, then reads the allowance again once it mined", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    await expect(s.grant()).rejects.toMatchObject({ leg: "reset" });
    // A reload: nothing but the record carries over.
    await expect(s.grant()).rejects.toMatchObject({ state: "sent", leg: "reset" });
    s.chain.receipts.set(HASH(1), "success");
    s.chain.allowances.set(ALLOWANCE, 0n);
    s.state.mined = 1n;
    const after = setup();
    after.chain.allowances.set(ALLOWANCE, 0n);
    after.chain.receipts.set(HASH(1), "success");
    await after.grant();
    expect(after.approvals().map((a) => a.amount)).toEqual([CAP]);
    expect(record()).toBe(settled(1n));
  });

  it("clears again when the pending clearing was cancelled in the wallet: its nonce passed proves only it won't land", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    await expect(s.grant()).rejects.toMatchObject({ leg: "reset" });
    // The wallet's cancel used its nonce and left the allowance as it was.
    s.forget();
    s.state.mined = 1n;
    const after = setup();
    after.chain.allowances.set(ALLOWANCE, SHORT);
    after.state.mined = 1n;
    await after.grant();
    expect(after.approvals().map((a) => a.amount)).toEqual([0n, CAP]);
  });

  it("lets no other window send between the two: the lock is held from the clearing through the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, SHORT);
    const first = s.grant(reviewAttempt(), CAP, {
      onLeg: (leg) => {
        if (leg === "cap") s.wallet.next = "hold";
      },
    });
    await vi.waitFor(() => expect(s.sends()).toHaveLength(2));
    await expect(s.grant()).rejects.toBeInstanceOf(GrantInProgressElsewhereError);
    expect(s.sends()).toHaveLength(2);
    s.wallet.release();
    await first;
    expect(amounts(s)).toEqual([0n, CAP]);
  });
});

describe("a clearing held beside an allowance that covers a smaller purchase", () => {
  // The clearing was the earlier purchase's: its cap is CAP, and the allowance it would clear (SHORT) covers a smaller one.
  const SHORT = 5n * MANA;
  const SMALL = SHORT;
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);

  /** An earlier purchase's clearing of SHORT handed over and still pending (`lost`: its wallet answer lost, so no hash). */
  async function heldClearing(opts: { lost?: boolean } = {}) {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    if (opts.lost) s.wallet.next = "lost";
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", leg: "reset" });
    expect(JSON.parse(record()!)).toMatchObject({ leg: "reset" });
    return s;
  }

  it("is never taken for enough while a clearing with a hash may still mine: held, with nothing sent", async () => {
    const s = await heldClearing();
    const kept = record();
    await expect(s.grant(reviewAttempt(), SMALL)).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent", leg: "reset" });
    expect(amounts(s)).toEqual([0n]);
    expect(record()).toBe(kept);
  });

  it("is never taken for enough beside a clearing with no hash, before or after the longest a wallet keeps its prompt", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const s = await heldClearing({ lost: true });
    await expect(s.grant(reviewAttempt(), SMALL)).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "prompt", leg: "reset" });
    vi.setSystemTime(Date.now() + DIRECT_GRANT_HOLD_MS);
    await expect(s.grant(reviewAttempt(), SMALL)).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "unknown", leg: "reset" });
    expect(amounts(s)).toEqual([0n]);
  });

  it("decides by the allowance the mined clearing left, as of the block that proved it, not by a covering one read behind it", async () => {
    await heldClearing();
    // A reload: the clearing mined, and a node behind it still answers SHORT at "latest".
    const after = setup();
    after.chain.receipts.set(HASH(1), "success");
    after.chain.allowances.set(ALLOWANCE, 0n);
    after.state.stale = SHORT;
    await after.grant(reviewAttempt(), SMALL);
    expect(amounts(after)).toEqual([SMALL]);
    expect(after.legs).toEqual(["cap"]);
    expect(record()).toBe(settled(1n));
  });

  it("asks for nothing once a cancel in the wallet released the clearing and left the allowance covering the purchase", async () => {
    const s = await heldClearing();
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
    s.forget();
    const after = setup();
    after.chain.allowances.set(ALLOWANCE, SHORT);
    after.state.mined = 1n;
    await after.grant(reviewAttempt(), SMALL);
    expect(after.wallet.requests).toHaveLength(0);
    expect(after.reads.counted.length).toBeGreaterThan(0);
    expect(record()).toBe(settled(1n));
  });

  it("uses a covering allowance as it is beside a held cap: nothing read of it, and its record left as it is", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, 0n);
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", leg: "cap" });
    const kept = record();
    const receipts = s.reads.receipts.length;
    s.chain.allowances.set(ALLOWANCE, SMALL);
    await s.grant(reviewAttempt(), SMALL);
    expect(s.wallet.sent).toHaveLength(1);
    expect(s.reads.receipts).toHaveLength(receipts);
    expect(record()).toBe(kept);
  });

  it("is never taken for enough beside a record that can't be read, which may hold a clearing", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, CAP);
    localStorage.setItem(directGrantKey(AUTH, BUYER), "{held");
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantRecordError);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe("{held");
  });
});

describe("a sent approval's nonce, looked for from the moment it is sent", () => {
  const SHORT = 5n * MANA;

  it("is kept when the chain shows it only early, and forgets it before the receipt's wait ends", async () => {
    // Shown at the send (the clock at 0), forgotten from the first poll on: replaced in the wallet meanwhile.
    const s: ReturnType<typeof setup> = setup({ mines: false, sender: () => (s.now() > 0 ? Promise.resolve(null) : undefined) });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true });
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1), nonce: "0" });
    // The replacement mined at that nonce: after a reload, the next purchase's approval goes out.
    s.state.mined = 1n;
    const after = setup({ mines: false, sender: () => Promise.resolve(null) });
    after.state.mined = 1n;
    await expect(after.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(after.wallet.sent).toHaveLength(1);
  });

  it("is read once more when the receipt's wait ends, for a chain that shows it only after the lookup's first read", async () => {
    const s = setup({ mines: false, sender: (_hash, call) => (call === 1 ? Promise.resolve(null) : undefined) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
  });

  it("stays held for good when the chain never shows it, and reads nothing once its outcome is told", async () => {
    const s = setup({ mines: false, sender: () => Promise.resolve(null) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    const reads = s.reads.senders.length;
    await new Promise((r) => setTimeout(r, 50));
    expect(s.reads.senders).toHaveLength(reads);
    expect(JSON.parse(record()!)).not.toHaveProperty("nonce");
    s.state.mined = 9n;
    await expect(s.grant()).rejects.toMatchObject({ state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("gives up a read that stalls, and reads again", async () => {
    // Real time: the first read never answers, the chain shows it for 100 ms, and the receipt's wait ends at 200.
    const sent = Date.now();
    const s = setup({ mines: false, wait: "real", sender: (_hash, call) => (call === 1 ? new Promise(() => {}) : Date.now() - sent > 100 ? Promise.resolve(null) : undefined) });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
  });

  it("doesn't hold up an approval whose receipt comes at once, and reads nothing after it", async () => {
    const s = setup({ sender: () => Promise.resolve(null) });
    const started = Date.now();
    await s.grant(reviewAttempt(), CAP, { lookup: { forMs: 30_000 } });
    expect(Date.now() - started).toBeLessThan(1_000);
    const after = s.reads.senders.length;
    await new Promise((r) => setTimeout(r, 50));
    expect(s.reads.senders).toHaveLength(after);
  });

  it("lets nothing the clearing's lookup reads late reach the cap's record, nor read past the clearing", async () => {
    let answer: (tx: Sender) => void = () => {};
    const s = setup({ sender: (hash) => (hash === HASH(1) ? new Promise((resolve) => (answer = resolve)) : undefined) });
    s.chain.allowances.set(ALLOWANCE, SHORT);
    const first = s.grant(reviewAttempt(), CAP, {
      onLeg: (leg) => {
        if (leg === "cap") s.wallet.next = "hold";
      },
    });
    await vi.waitFor(() => expect(s.sends()).toHaveLength(2));
    const cap = JSON.parse(record()!) as { attempt: string; leg: string };
    expect(cap.leg).toBe("cap");
    // The clearing's read answers now, its approval long mined.
    answer({ from: BUYER, nonce: 0n, chainId: CHAIN.ETHEREUM });
    await new Promise((r) => setTimeout(r, 30));
    expect(JSON.parse(record()!)).toEqual(cap);
    expect(s.reads.senders.filter((h) => h === HASH(1))).toHaveLength(1);
    s.wallet.release();
    await first;
  });
});

describe("a wallet answer that isn't a transaction hash", () => {
  it.each([
    ["a short hash", () => "0x12"],
    ["not a string", () => 42],
  ])("is held as an approval with no hash when it is %s: nothing is read for it, and nothing more is sent", async (_name, answer) => {
    const s = setup({ mines: false, hashes: answer });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: false });
    expect(s.reads.receipts).toEqual([]);
    expect(s.reads.senders).toEqual([]);
    const held = JSON.parse(record()!) as Record<string, unknown>;
    expect(held).toMatchObject({ leg: "cap" });
    expect(held).not.toHaveProperty("hash");
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "prompt" });
    expect(s.wallet.sent).toHaveLength(1);
  });
});

describe("a send the page's own guard refuses before the wallet gets it", () => {
  const SHORT = 5n * MANA;
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);

  /** The next transaction is answered by `error` in the wallet's place, once its record is kept: the wallet never sees it. */
  function guardNextSend(s: ReturnType<typeof setup>, error: unknown) {
    const request = s.wallet.request;
    s.wallet.request = async (args) => {
      if (args.method !== "eth_sendTransaction") return request(args);
      s.wallet.request = request;
      s.wallet.requests.push(args);
      expect(record()).not.toBe(null);
      throw error;
    };
  }

  it("holds nothing when it is the guard's own refusal, which goes on as it is: the next try sends", async () => {
    const s = setup();
    const refusal = new RefusedBeforeWallet("Your sign-in changed meanwhile.");
    guardNextSend(s, refusal);
    await expect(s.grant()).rejects.toBe(refusal);
    expect(record()).toBe(null);
    expect(s.wallet.sent).toHaveLength(0);
    await s.grant();
    expect(amounts(s)).toEqual([CAP]);
  });

  it.each([
    ["an error that only shares its name", () => Object.assign(new Error("Your sign-in changed meanwhile."), { name: "RefusedBeforeWallet" })],
    ["a 4100 alone", () => Object.assign(new Error("Unauthorized"), { code: 4100 })],
    ["one nested as another error's cause", () => new Error("The wallet failed.", { cause: new RefusedBeforeWallet("Your sign-in changed meanwhile.") })],
  ])("stays held for %s, which proves nothing", async (_name, error) => {
    const s = setup();
    guardNextSend(s, error());
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: false });
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap" });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "prompt" });
    expect(s.wallet.sent).toHaveLength(0);
  });

  it("sends no cap after a clearing it refused, and holds nothing: the next try clears, then approves the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, SHORT);
    const refusal = new RefusedBeforeWallet("Your sign-in changed meanwhile.");
    guardNextSend(s, refusal);
    await expect(s.grant()).rejects.toBe(refusal);
    expect(s.legs).toEqual(["reset"]);
    expect(amounts(s)).toEqual([]);
    expect(record()).toBe(null);
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
  });
});

describe("the allowance read once a held approval is released", () => {
  const SHORT = 1n;
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);

  /**
   * A short allowance cleared, then the cap approved, both mined, the cap's receipt not yet shown: held with its hash. The
   * next try finds that receipt in block 10.
   */
  async function heldAfterMinedCap(s: ReturnType<typeof setup>) {
    s.chain.allowances.set(ALLOWANCE, SHORT);
    s.state.hidden.add(HASH(2));
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: true, leg: "cap" });
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
    s.state.hidden.clear();
    s.state.block = 10n;
  }

  it.each([
    ["the short one it replaced", SHORT],
    ["zero", 0n],
  ])("takes no read from a node behind the receipt answering %s: the cap that mined is used, nothing is sent or undone", async (_name, stale) => {
    const s = setup();
    await heldAfterMinedCap(s);
    s.state.stale = stale;
    s.state.at = (block) => (block >= 10n ? CAP : stale);
    const heads = [9n, 9n, 10n];
    s.state.head = () => heads.shift() ?? 10n;
    // A prompt asked for now would be turned down.
    s.wallet.next = "reject";
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
    // The first read, as of the newest block (past the clearing's), then the release's, as of the receipt's.
    expect(s.reads.pinned).toEqual([9n, 10n]);
    expect(record()).toBe(settled(10n));
  });

  it("sends nothing while no node is as recent as the receipt, keeps the record, and gives up after five reads; a later try decides", async () => {
    const s = setup();
    await heldAfterMinedCap(s);
    s.state.stale = 0n;
    s.state.at = (block) => (block >= 10n ? CAP : 0n);
    let heads = 0;
    s.state.head = () => {
      heads++;
      return 9n;
    };
    const before = s.now();
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    // The first read (block 9 is past the clearing's), then five for the release.
    expect(heads).toBe(6);
    expect(s.now() - before).toBe(4_000);
    expect(s.reads.pinned).toEqual([9n]);
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", hash: HASH(2), floor: "1" });
    // After a reload, with a node that caught up: the cap that mined covers it, and is used as it is beside its record.
    s.state.head = null;
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.reads.pinned).toEqual([9n, 10n]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", hash: HASH(2), floor: "1" });
  });

  it("reads it as of the node's newest block, not the receipt's: one a later sale left short is cleared, then the cap approved", async () => {
    const s = setup();
    await heldAfterMinedCap(s);
    // A sale in block 12 spent the price, leaving what a USD-pegged price didn't need.
    s.chain.allowances.set(ALLOWANCE, CAP - PRICE);
    s.state.head = () => 12n;
    s.state.at = (block) => (block >= 12n ? CAP - PRICE : CAP);
    await s.grant();
    expect(s.reads.pinned).toEqual([12n, 12n]);
    expect(amounts(s)).toEqual([0n, CAP, 0n, CAP]);
  });

  it("reads the node's newest block only as a quantity, and pins the call to it in hex", async () => {
    const calls: unknown[][] = [];
    const s = setup({
      rpc: (method, params) => {
        if (method === "eth_call" && params[1] !== "latest") calls.push(params);
        return undefined;
      },
    });
    await heldAfterMinedCap(s);
    s.state.stale = SHORT;
    await s.grant();
    // One read, as of block 10 (the cap that mined covers it, and is used as it is beside its record).
    expect(calls.map((params) => params[1])).toEqual(["0xa"]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", floor: "1" });
  });

  it("takes a receipt the next try can't find for no release: the count and the allowance as of one block, and a node behind them sends nothing", async () => {
    const s = setup();
    await heldAfterMinedCap(s);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", hash: HASH(2), nonce: "1" });
    // Behind block 10, the cap (nonce 1) isn't mined and the allowance is the short one.
    s.state.stale = SHORT;
    s.state.at = (block) => (block >= 10n ? CAP : SHORT);
    s.state.countAt = (block) => (block >= 10n ? 2n : 1n);
    s.state.head = () => 9n;
    s.wallet.next = "reject";
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    // The next try reaches a node that doesn't show the receipt: only the count as of its newest block could release it.
    s.state.hidden.add(HASH(2));
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent", leg: "cap" });
    expect(s.reads.counted).toEqual([9n]);
    // Only each try's first read, as of block 9 (past the clearing's): short there.
    expect(s.reads.pinned).toEqual([9n, 9n]);
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(2), nonce: "1" });
    // Once that node has caught up, the cap that mined covers it, and is used as it is beside its record.
    s.state.head = () => 10n;
    await s.grant();
    expect(s.reads.counted).toEqual([9n]);
    expect(s.reads.pinned).toEqual([9n, 9n, 10n]);
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(2), nonce: "1", floor: "1" });
  });

  it("releases one replaced at its nonce only by the count as of the node's newest block, and reads the allowance as of that block", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", hash: HASH(1), nonce: "0" });
    // A speed-up mined at its nonce in block 10 and set the allowance; nodes forgot the original, which never gets a receipt.
    s.forget();
    s.chain.allowances.set(ALLOWANCE, CAP);
    s.state.mined = 1n;
    s.state.stale = 0n;
    s.state.at = (block) => (block >= 10n ? CAP : 0n);
    s.state.countAt = (block) => (block >= 10n ? 1n : 0n);
    s.state.head = () => 9n;
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1) });
    s.state.head = () => 10n;
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    expect(s.reads.counted).toEqual([9n, 10n]);
    expect(s.reads.pinned).toEqual([10n]);
    expect(record()).toBe(settled(10n));
  });

  it("keeps the record, and sends nothing, when the count released it but the allowance can't be read as of that block", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    // A cancel used its nonce: the allowance is still zero.
    s.forget();
    s.state.mined = 1n;
    s.state.at = () => {
      throw new Error("the RPC is down");
    };
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.wallet.sent).toHaveLength(1);
    expect(s.reads.counted).toHaveLength(5);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1) });
    s.state.at = null;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it("holds one only its nonce could release when the reader can't read as of a block", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.unpin();
    s.forget();
    s.state.mined = 1n;
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    expect(s.reads.counted).toEqual([]);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1) });
  });

  it("holds one only its nonce could release when the reader has no mined count", async () => {
    const s = setup({ mines: false, counts: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.forget();
    s.state.mined = 1n;
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent" });
    expect(s.wallet.sent).toHaveLength(1);
    expect(s.reads.pinned).toEqual([]);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(1) });
  });

  it("tries a count it couldn't read again at a new head, and reads the allowance as of that one", async () => {
    let fails = 1;
    const s = setup({ mines: false, countUnreadable: () => fails-- > 0 });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    // A speed-up mined at its nonce and set the allowance; nodes forgot the original.
    s.forget();
    s.chain.allowances.set(ALLOWANCE, CAP);
    s.state.mined = 1n;
    s.state.stale = 0n;
    const heads = [30n, 31n];
    s.state.head = () => heads.shift() ?? 31n;
    fails = 1;
    await s.grant();
    expect(s.reads.counted).toEqual([30n, 31n]);
    expect(s.reads.pinned).toEqual([31n]);
    expect(s.wallet.sent).toHaveLength(1);
    expect(record()).toBe(settled(31n));
  });

  it("holds at once, with no second try, on a count equal to a nonce of zero", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(JSON.parse(record()!)).toMatchObject({ nonce: "0" });
    s.forget();
    s.state.mined = 0n;
    const before = s.now();
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "sent" });
    expect(s.reads.counted).toHaveLength(1);
    expect(s.reads.pinned).toEqual([]);
    expect(s.now()).toBe(before);
    expect(s.wallet.sent).toHaveLength(1);
  });

  it("asks the count and the allowance as of the block the node named, in hex", async () => {
    const asked: unknown[][] = [];
    const s = setup({
      mines: false,
      rpc: (method, params) => {
        if (method === "eth_getTransactionCount" || (method === "eth_call" && params[1] !== "latest")) asked.push([method, ...params]);
        return undefined;
      },
    });
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    s.forget();
    s.state.mined = 1n;
    s.state.block = 26n;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantUnsettledError);
    expect(asked.map(([method, , block]) => [method, block])).toEqual([
      ["eth_getTransactionCount", "0x1a"],
      ["eth_call", "0x1a"],
    ]);
    expect(asked[0]![1]).toBe(BUYER);
  });

  it("holds it, with nothing sent, when the reader can't read as of a block", async () => {
    const s = setup();
    await heldAfterMinedCap(s);
    s.unpin();
    s.state.stale = SHORT;
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(2) });
  });

  it.each([
    ["true", true],
    ["empty", ""],
    ["bare", "0x"],
    ["a number", 10],
  ])("takes no newest block the node answers %s: nothing is read at it, nothing sent, and the record stays", async (_name, answer) => {
    let malformed = false;
    const s = setup({ rpc: (method) => (malformed && method === "eth_blockNumber" ? answer : undefined) });
    await heldAfterMinedCap(s);
    malformed = true;
    s.state.stale = SHORT;
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.reads.pinned).toEqual([]);
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(JSON.parse(record()!)).toMatchObject({ hash: HASH(2) });
  });
});

describe("the newest block this browser saw one of them confirmed at (its floor)", () => {
  /** An earlier approval's leftover, short of the cap. */
  const WEI = 1n;
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);
  const allowanceReads = (s: ReturnType<typeof setup>) => s.chain.calls.filter((c) => c.data.startsWith("0xdd62ed3e")).length;

  /** From 1 wei, a clearing and the cap, both mined in block 12: the floor is 12. */
  async function grantedAt12(s: ReturnType<typeof setup>) {
    s.chain.allowances.set(ALLOWANCE, WEI);
    s.state.block = 12n;
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(record()).toBe(settled(12n));
  }

  it.each([
    ["the 1 wei it replaced", WEI],
    ["zero", 0n],
  ])("sends nothing when a node behind the cap answers %s at latest: the cap is read as of a block past it, and used as it is", async (_name, stale) => {
    const s = setup();
    await grantedAt12(s);
    s.state.stale = stale;
    s.state.at = (block) => (block >= 12n ? CAP : stale);
    // A prompt asked for now would be turned down: a second clearing, then a declined cap, would leave nothing approved.
    s.wallet.next = "reject";
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(CAP);
    expect(s.reads.pinned).toEqual([12n]);
    expect(record()).toBe(settled(12n));
  });

  it("sends nothing while every node is behind it, and gives up after five reads; one that caught up decides", async () => {
    const s = setup();
    await grantedAt12(s);
    s.state.stale = WEI;
    s.state.at = (block) => (block >= 12n ? CAP : WEI);
    let heads = 0;
    s.state.head = () => {
      heads++;
      return 11n;
    };
    const before = s.now();
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(heads).toBe(5);
    expect(s.now() - before).toBe(4_000);
    expect(s.reads.pinned).toEqual([]);
    expect(s.sends()).toHaveLength(2);
    expect(record()).toBe(settled(12n));
    // It catches up on the third read.
    const caught = [11n, 11n, 12n];
    s.state.head = () => caught.shift() ?? 12n;
    await s.grant();
    expect(s.reads.pinned).toEqual([12n]);
    expect(s.sends()).toHaveLength(2);
  });

  it("keeps it across a reload: the next page sends nothing on a node behind it", async () => {
    await grantedAt12(setup());
    const after = setup();
    after.chain.allowances.set(ALLOWANCE, CAP);
    after.state.stale = WEI;
    after.state.head = () => 11n;
    await expect(after.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(after.sends()).toHaveLength(0);
    after.state.head = () => 12n;
    await after.grant();
    expect(after.sends()).toHaveLength(0);
    expect(after.reads.pinned).toEqual([12n]);
    expect(record()).toBe(settled(12n));
  });

  it("reads a later spend as of the node's newest block: one a sale left short is cleared, then the cap approved, and it moves on", async () => {
    const s = setup();
    await grantedAt12(s);
    // A sale in block 14 spent the price; nodes behind it still answer the cap.
    s.chain.allowances.set(ALLOWANCE, CAP - PRICE);
    s.state.stale = CAP;
    s.state.at = (block) => (block >= 14n ? CAP - PRICE : CAP);
    // The node has block 15 once the clearing mined there: the cap's fee is checked as of it.
    s.state.head = () => (s.approvals().length > 2 ? 15n : 14n);
    s.state.block = 15n;
    await s.grant();
    expect(s.reads.pinned).toEqual([14n]);
    expect(s.reads.fees.filter((r) => r.startsWith("balance"))).toEqual([`balance ${BUYER} 12`, `balance ${BUYER} 12`, `balance ${BUYER} 14`, `balance ${BUYER} 15`]);
    expect(amounts(s)).toEqual([0n, CAP, 0n, CAP]);
    expect(record()).toBe(settled(15n));
  });

  it("keeps it when the wallet turns down the next approval", async () => {
    const s = setup();
    await grantedAt12(s);
    s.chain.allowances.set(ALLOWANCE, 0n);
    s.state.head = () => 14n;
    s.wallet.next = "reject";
    await expect(s.grant()).rejects.toMatchObject({ code: 4001 });
    expect(record()).toBe(settled(12n));
  });

  it("never moves back for a receipt in an older block", async () => {
    const s = setup();
    await grantedAt12(s);
    s.chain.allowances.set(ALLOWANCE, 0n);
    s.state.head = () => 14n;
    s.state.block = 7n;
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP, CAP]);
    expect(record()).toBe(settled(12n));
  });

  it("never moves back for a clearing confirmed in a block older than the one kept, carried into the next approval's record", async () => {
    const s = setup();
    await grantedAt12(s);
    s.chain.allowances.set(ALLOWANCE, CAP - PRICE);
    s.state.head = () => 14n;
    s.state.block = 7n;
    await expect(declineCap(s)).rejects.toMatchObject({ code: 4001 });
    expect(amounts(s)).toEqual([0n, CAP, 0n]);
    expect(record()).toBe(settled(12n));
  });

  it("leaves the approval's record, its hash the evidence, when the floor can't be written: the next try proves it again", async () => {
    const s = setup();
    s.state.block = 12n;
    const setItem = Storage.prototype.setItem;
    const full = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (value.startsWith('{"floor"')) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await s.grant();
    } finally {
      full.mockRestore();
    }
    expect(amounts(s)).toEqual([CAP]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap", hash: HASH(1) });
    // Nothing proves it as of a node behind it, so nothing is sent.
    s.state.stale = 0n;
    s.state.at = (block) => (block >= 12n ? CAP : 0n);
    s.state.head = () => 11n;
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(s.sends()).toHaveLength(1);
    // One that caught up proves it, and the floor is kept then.
    s.state.head = () => 12n;
    await s.grant();
    expect(s.sends()).toHaveLength(1);
    expect(record()).toBe(settled(12n));
  });

  /** Storage that refuses the first write of a floor alone (a full quota, say) and takes every other. */
  function refuseFirstFloorWrite() {
    const setItem = Storage.prototype.setItem;
    let refused = false;
    return vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (!refused && value.startsWith('{"floor"')) {
        refused = true;
        throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      }
      setItem.call(this, key, value);
    });
  }
  /** A grant whose cap prompt is turned down in the wallet, after whatever came before it went through. */
  const declineCap = (s: ReturnType<typeof setup>, cap = CAP) =>
    s.grant(reviewAttempt(), cap, {
      onLeg: (leg) => {
        if (leg === "cap") s.wallet.next = "reject";
      },
    });

  it("carries a mined clearing's block into the cap's record when its own floor wasn't kept: a declined cap leaves it", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 2n);
    s.state.block = 12n;
    const full = refuseFirstFloorWrite();
    try {
      await expect(declineCap(s)).rejects.toMatchObject({ code: 4001 });
    } finally {
      full.mockRestore();
    }
    expect(amounts(s)).toEqual([0n]);
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(0n);
    expect(record()).toBe(settled(12n));
    // A node behind the clearing answers the 2 wei it cleared: a smaller purchase takes nothing from it.
    s.state.stale = 2n;
    s.state.at = (block) => (block >= 12n ? 0n : 2n);
    s.state.head = () => 11n;
    await expect(s.grant(reviewAttempt(), 1n)).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(amounts(s)).toEqual([0n]);
    // A reload, on the same node.
    const after = setup();
    after.state.stale = 2n;
    after.state.at = (block) => (block >= 12n ? 0n : 2n);
    after.state.head = () => 11n;
    await expect(after.grant(reviewAttempt(), 1n)).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(after.sends()).toHaveLength(0);
    // Once it caught up: zero, so one approval of the cap.
    after.state.head = () => 12n;
    await after.grant(reviewAttempt(), 1n);
    expect(after.approvals().map((a) => a.amount)).toEqual([1n]);
    expect(after.reads.pinned).toEqual([12n]);
    expect(record()).toBe(settled(12n));
  });

  it("carries a release's block into the next approval's record when its own floor wasn't kept: a declined cap leaves it", async () => {
    const s = setup({ mines: false });
    s.chain.allowances.set(ALLOWANCE, 2n);
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", leg: "reset" });
    // A reload: the clearing mined in block 20.
    const after = setup();
    after.chain.receipts.set(HASH(1), "success");
    after.state.block = 20n;
    const full = refuseFirstFloorWrite();
    try {
      await expect(declineCap(after)).rejects.toMatchObject({ code: 4001 });
    } finally {
      full.mockRestore();
    }
    expect(after.reads.pinned).toEqual([20n]);
    expect(record()).toBe(settled(20n));
    after.state.stale = 2n;
    after.state.at = (block) => (block >= 20n ? 0n : 2n);
    after.state.head = () => 19n;
    await expect(after.grant(reviewAttempt(), 1n)).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(after.wallet.sent).toHaveLength(0);
  });

  it("sends no cap, and keeps the clearing's own record, when neither its floor nor the cap's record can be kept", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 2n);
    s.state.block = 12n;
    const setItem = Storage.prototype.setItem;
    const full = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, key: string, value: string) {
      if (value.startsWith('{"floor"') || value.includes('"leg":"cap"')) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, key, value);
    });
    try {
      await expect(s.grant()).rejects.toBeInstanceOf(GrantNotRecordedError);
    } finally {
      full.mockRestore();
    }
    expect(amounts(s)).toEqual([0n]);
    expect(s.legs).toEqual(["reset", "cap"]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "reset", hash: HASH(1) });
    // The next try proves the clearing from its record, as of a block past its receipt, and approves the cap.
    s.state.stale = 2n;
    s.state.at = (block) => (block >= 12n ? 0n : 2n);
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.reads.pinned).toEqual([12n]);
    expect(record()).toBe(settled(12n));
  });

  it("takes no release as of a block before it: a count past the nonce there, and the allowance there, decide nothing", async () => {
    const s = setup({ mines: false });
    // A cap handed over (nonce 0, its receipt never shown), beside the floor a later sale in block 15 set.
    localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ at: Date.now(), attempt: "earlier", leg: "cap", hash: HASH(99), nonce: "0", floor: "15" }));
    // A speed-up of it mined in block 13, setting the cap, and the sale in 15 spent the price.
    s.state.countAt = (block) => (block >= 13n ? 1n : 0n);
    s.state.at = (block) => (block >= 15n ? CAP - PRICE : block >= 13n ? CAP : 0n);
    const heads = [16n, 14n, 16n];
    s.state.head = () => heads.shift() ?? 16n;
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", leg: "reset" });
    expect(s.reads.counted).toEqual([16n]);
    expect(s.reads.pinned).toEqual([16n, 16n]);
    expect(amounts(s)).toEqual([0n]);
    expect(JSON.parse(record()!)).toMatchObject({ leg: "reset", floor: "16" });
  });

  it.each([
    ["a floor that isn't a string", { floor: 12 }],
    ["a floor with a leading zero", { floor: "012" }],
    ["a negative floor", { floor: "-1" }],
    ["nothing at all", {}],
    ["a held approval with no attempt", { at: 1, leg: "cap", floor: "12" }],
  ])("takes a record with %s for one it can't read: nothing is read or sent", async (_name, stored) => {
    const s = setup();
    localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify(stored));
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantRecordError);
    expect(allowanceReads(s)).toBe(0);
    expect(s.sends()).toHaveLength(0);
  });
});

describe("a first allowance read that hangs, with no floor yet", () => {
  it.each([
    ["ignores its abort", false],
    ["stops at its abort", true],
  ])("is no answer once its bound passes, from a node that %s: nothing sent, the lock let go, and a late answer starts nothing", async (_name, stops) => {
    const signals: (AbortSignal | undefined)[] = [];
    const answers: ((data: Hex) => void)[] = [];
    const locks = createFakeLocks();
    const s = setup({
      locks,
      latest: (signal) => {
        signals.push(signal);
        return new Promise<Hex>((resolve, reject) => {
          answers.push(resolve);
          if (stops) signal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
        });
      },
    });
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    // The read was asked with the bound's own signal, aborted once it passed.
    expect(signals).toHaveLength(1);
    expect(signals[0]).toBeInstanceOf(AbortSignal);
    expect(signals[0]!.aborted).toBe(true);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBeNull();
    expect(locks.held.size).toBe(0);
    // The node answers late, with nothing approved: nothing restarts.
    for (const answer of answers) answer(encodeFunctionResult({ abi: ERC20_ABI, functionName: "allowance", result: 0n }));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBeNull();
  });
});

describe("a clearing held with no hash, before any read", () => {
  const HASH = `0x${"9".repeat(64)}`;
  /** Held records of the scope, written as an earlier attempt left them, with a floor kept beside them. */
  const holding = (grant: { at: number; leg: "reset" | "cap"; hash?: string }) => {
    localStorage.setItem(directGrantKey(AUTH, BUYER), JSON.stringify({ attempt: "earlier", ...grant, floor: "12" }));
    return record();
  };
  /** A rail that counts every read it is asked for, each of which fails: the read Jarvis saw wasted under the lock. */
  function counted() {
    let rpc = 0;
    const locks = createFakeLocks();
    const fail = () => {
      rpc++;
      return true;
    };
    const s = setup({ locks, unreadable: fail, receiptsUnreadable: fail, countUnreadable: fail });
    s.state.head = () => {
      rpc++;
      return 20n;
    };
    return { s, locks, rpc: () => rpc + s.reads.senders.length };
  }

  it.each([
    ["before", 0, "prompt"],
    ["after", DIRECT_GRANT_HOLD_MS, "unknown"],
  ] as const)("%s the longest a wallet keeps its prompt, is told held at once: no read, nothing asked, its record kept and the lock let go", async (_when, elapsed, state) => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const { s, locks, rpc } = counted();
    const kept = holding({ at: Date.now() - elapsed, leg: "reset" });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state, leg: "reset" });
    expect(rpc()).toBe(0);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe(kept);
    expect(locks.held.size).toBe(0);
  });

  it("a clearing held with its hash is still read: what the chain shows of it decides", async () => {
    const { s, rpc } = counted();
    const kept = holding({ at: Date.now(), leg: "reset", hash: HASH });
    await expect(s.grant()).rejects.toBeInstanceOf(AllowanceUnreadError);
    expect(rpc()).toBeGreaterThan(0);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe(kept);
  });

  it("a cap held with no hash still reads, and an allowance that covers the purchase is used as it is", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, CAP);
    s.state.block = 20n;
    const kept = holding({ at: Date.now(), leg: "cap" });
    await s.grant();
    expect(s.chain.calls.filter((c) => c.data.startsWith("0xdd62ed3e")).length).toBeGreaterThan(0);
    expect(s.wallet.requests).toHaveLength(0);
    expect(record()).toBe(kept);
  });
});

describe("the network fee, checked before the wallet is asked for each approval", () => {
  /** The fake chain's estimate (50,000 gas) times its price (1 gwei). */
  const FEE = 50_000n * 10n ** 9n;
  const CAP_CALL = encodeAuthorizationCall(AUTH, true, CAP);
  const RESET_CALL = encodeAuthorizationCall(AUTH, false);
  const amounts = (s: ReturnType<typeof setup>) => s.approvals().map((a) => a.amount);
  const estimates = (s: ReturnType<typeof setup>) => s.reads.fees.filter((r) => r.startsWith("estimate"));
  /** Nothing went to the wallet or the relay, and nothing was recorded. */
  function nothingSent(s: ReturnType<typeof setup>) {
    expect(s.wallet.requests.filter((r) => r.method === "eth_sendTransaction" || SIGNATURE_PROMPTS.has(r.method))).toEqual([]);
    expect(s.relay.posts).toHaveLength(0);
    expect(s.legs).toEqual([]);
    expect(record()).toBe(null);
  }

  it("reads the balance, the estimate of the exact approve the wallet gets and the price, as of one block, then sends it", async () => {
    const s = setup();
    await s.grant();
    expect(s.reads.fees).toEqual([`balance ${BUYER} 1`, `estimate ${BUYER} ${ETH_MANA} ${CAP_CALL} 1`, "price"]);
    expect(s.wallet.sent.map((t) => t.data)).toEqual([CAP_CALL]);
    expect(s.legs).toEqual(["cap"]);
    expect(record()).toBe(settled(1n));
  });

  it.each([
    ["exactly the fee", FEE],
    ["more than the fee", FEE + 1n],
  ])("sends with a balance of %s", async (_name, balance) => {
    const s = setup();
    s.chain.fees.balance = balance;
    await s.grant();
    expect(amounts(s)).toEqual([CAP]);
  });

  it("refuses a zero balance as short before any estimate, with nothing announced, recorded or sent", async () => {
    const s = setup();
    s.chain.fees.balance = 0n;
    await expect(s.grant()).rejects.toMatchObject({
      name: "NetworkFeeError",
      reason: "short",
      leg: "cap",
      cleared: false,
      message: "Your wallet doesn't hold enough ETH for this approval's estimated network fee, so it wasn't sent.",
    });
    expect(s.reads.fees).toEqual([`balance ${BUYER} 1`]);
    nothingSent(s);
  });

  it("refuses a balance one wei short of the estimated fee", async () => {
    const s = setup();
    s.chain.fees.balance = FEE - 1n;
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "short" });
    expect(s.reads.fees).toEqual([`balance ${BUYER} 1`, `estimate ${BUYER} ${ETH_MANA} ${CAP_CALL} 1`, "price"]);
    nothingSent(s);
  });

  it("refuses when the node can't estimate the approval, tried again at a new head each time", async () => {
    const s = setup();
    let head = 1n;
    s.state.head = () => head++;
    s.state.fee = { gas: () => Promise.reject(new Error("execution reverted")) };
    const e = await s.grant().catch((err: unknown) => err);
    expect(e).toBeInstanceOf(NetworkFeeError);
    expect(e).toMatchObject({ reason: "estimate", message: "The network couldn't estimate this approval's fee, so it wasn't sent. Try again." });
    expect(estimates(s).map((r) => r.split(" ").at(-1))).toEqual(["1", "2", "3", "4", "5"]);
    nothingSent(s);
  });

  it.each(["balanceAt", "estimateGasAt", "gasPrice"] as const)("refuses, with nothing read or sent, a reader that has no %s", async (read) => {
    const s = setup();
    s.without(read);
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "unread", leg: "cap" });
    expect(s.reads.fees).toEqual([]);
    nothingSent(s);
  });

  it.each([
    ["balance", "unread"],
    ["gas", "estimate"],
    ["price", "unread"],
  ] as const)("gives up a %s read that never answers, within its time, and sends nothing", async (read, reason) => {
    const s = setup();
    s.state.fee = { [read]: () => new Promise<bigint>(() => {}) };
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason });
    nothingSent(s);
  });

  it.each([
    ["eth_getBalance", "0x", "unread"],
    ["eth_getBalance", true, "unread"],
    ["eth_estimateGas", "", "estimate"],
    ["eth_estimateGas", 50_000, "estimate"],
    ["eth_gasPrice", "1", "unread"],
    ["eth_gasPrice", null, "unread"],
  ])("takes no fee from a node whose %s answers %j (the production decoder), and sends nothing", async (method, answer, reason) => {
    const s = setup({ rpc: (m) => (m === method ? answer : undefined) });
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason });
    nothingSent(s);
  });

  it("asks the node, over the production reader, for the balance and estimate as of one block and the price", async () => {
    const asked: [string, unknown[]][] = [];
    const s = setup({
      rpc: (method, params) => {
        if (method === "eth_getBalance" || method === "eth_estimateGas" || method === "eth_gasPrice") asked.push([method, params]);
        return undefined;
      },
    });
    await s.grant();
    expect(asked).toEqual([
      ["eth_getBalance", [BUYER, "0x1"]],
      ["eth_estimateGas", [{ from: BUYER, to: ETH_MANA, data: CAP_CALL }, "0x1"]],
      ["eth_gasPrice", []],
    ]);
    expect(amounts(s)).toEqual([CAP]);
  });

  it("stops once the purchase ends during a read: told as cancelled, with nothing announced, recorded or sent", async () => {
    const s = setup();
    const review = reviewAttempt();
    s.state.fee = {
      gas: async () => {
        review.revoke();
        return 50_000n;
      },
    };
    await expect(s.grant(review)).rejects.toBeInstanceOf(GrantCancelledError);
    nothingSent(s);
  });

  it("reads no more once the purchase ended during a read that failed", async () => {
    const s = setup();
    const review = reviewAttempt();
    s.state.fee = {
      gas: async () => {
        review.revoke();
        throw new Error("the RPC is down");
      },
    };
    await expect(s.grant(review)).rejects.toBeInstanceOf(GrantCancelledError);
    expect(estimates(s)).toHaveLength(1);
    nothingSent(s);
  });

  it("refuses the clearing itself, checked for the approve of zero, with nothing announced, recorded or sent", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 1n);
    s.chain.fees.balance = FEE - 1n;
    const cleared = vi.fn();
    await expect(s.grant(undefined, CAP, { onCleared: cleared })).rejects.toMatchObject({ name: "NetworkFeeError", reason: "short", leg: "reset", cleared: false });
    expect(estimates(s)).toEqual([`estimate ${BUYER} ${ETH_MANA} ${RESET_CALL} 1`]);
    expect(cleared).not.toHaveBeenCalled();
    expect(s.chain.allowances.get(ALLOWANCE)).toBe(1n);
    nothingSent(s);
  });

  it("after a clearing mined, refuses a cap whose fee no longer checks out, keeps the clearing's floor, and a retry sends only the cap", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 1n);
    s.state.block = 7n;
    let checks = 0;
    s.state.fee = { balance: async () => (++checks === 1 ? 10n ** 18n : FEE - 1n) };
    const cleared = vi.fn();
    await expect(s.grant(undefined, CAP, { onCleared: cleared })).rejects.toMatchObject({
      name: "NetworkFeeError",
      reason: "short",
      leg: "cap",
      cleared: true,
      message: "Your earlier MANA approval was cleared, but your wallet doesn't hold enough ETH for the new approval's estimated network fee, so the new one wasn't sent.",
    });
    expect(amounts(s)).toEqual([0n]);
    expect(s.legs).toEqual(["reset"]);
    expect(cleared).toHaveBeenCalledTimes(1);
    expect(estimates(s)).toEqual([`estimate ${BUYER} ${ETH_MANA} ${RESET_CALL} 7`, `estimate ${BUYER} ${ETH_MANA} ${CAP_CALL} 7`]);
    expect(record()).toBe(settled(7n));
    s.state.fee = null;
    await s.grant(undefined, CAP, { onCleared: cleared });
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.legs).toEqual(["reset", "cap"]);
    expect(cleared).toHaveBeenCalledTimes(1);
    expect(record()).toBe(settled(7n));
  });

  it("never checks the cap's fee as of a block before the clearing: a node behind it sends nothing more", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 1n);
    s.state.block = 7n;
    // Block 7 for the clearing's own check; a node one block behind it once the clearing mined there.
    s.state.head = () => (s.approvals().length > 0 ? 6n : 7n);
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "unread", leg: "cap", cleared: true });
    expect(amounts(s)).toEqual([0n]);
    expect(s.reads.fees.filter((r) => r.startsWith("balance"))).toEqual([`balance ${BUYER} 7`]);
    expect(record()).toBe(settled(7n));
  });

  it("on the next attempt, never checks the cap's fee as of a block before the clearing an earlier one kept: behind it, nothing is sent", async () => {
    const s = setup();
    s.chain.allowances.set(ALLOWANCE, 1n);
    s.state.block = 7n;
    // The clearing's own check passes; from then on the account holds enough ETH only before block 7, where it mined.
    let checks = 0;
    s.state.fee = { balance: async (block) => (++checks === 1 || block < 7n ? 10n ** 18n : FEE - 1n) };
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "short", leg: "cap", cleared: true });
    expect(amounts(s)).toEqual([0n]);
    expect(record()).toBe(settled(7n));
    const handoffs = () => s.wallet.requests.filter((r) => r.method === "eth_sendTransaction").length;
    const sent = handoffs();
    // The next attempt: its allowance is read at block 7, then the node falls one block behind the clearing.
    let heads = 0;
    s.state.head = () => (heads++ === 0 ? 7n : 6n);
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "unread", leg: "cap", cleared: false });
    expect(handoffs()).toBe(sent);
    expect(amounts(s)).toEqual([0n]);
    expect(s.legs).toEqual(["reset"]);
    expect(record()).toBe(settled(7n));
    // Caught up, still one wei short: refused as short.
    s.state.head = () => 8n;
    await expect(s.grant()).rejects.toMatchObject({ name: "NetworkFeeError", reason: "short", leg: "cap", cleared: false });
    expect(amounts(s)).toEqual([0n]);
    expect(record()).toBe(settled(7n));
    // Funded: only the cap goes out.
    s.state.fee = null;
    await s.grant();
    expect(amounts(s)).toEqual([0n, CAP]);
    expect(s.legs).toEqual(["reset", "cap"]);
    // No fee was ever read as of a block before the clearing's.
    expect(s.reads.fees.filter((r) => !r.startsWith("price")).map((r) => BigInt(r.split(" ").at(-1)!)).every((block) => block >= 7n)).toBe(true);
  });

  it("keeps an error the wallet returns after a fee that checked out held, as before: the check proves nothing the wallet says", async () => {
    const s = setup();
    const request = s.wallet.request;
    s.wallet.request = async (args) => {
      if (args.method !== "eth_sendTransaction") return request(args);
      s.wallet.request = request;
      s.wallet.requests.push(args);
      throw Object.assign(new Error("insufficient funds for gas * price + value"), { code: -32000 });
    };
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantUnsettledError", sent: false, leg: "cap" });
    expect(JSON.parse(record()!)).toMatchObject({ leg: "cap" });
    await expect(s.grant()).rejects.toMatchObject({ name: "DirectGrantInFlightError", state: "prompt" });
    expect(s.reads.fees).toHaveLength(3);
  });
});
