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
import type { ChainReader } from "../chain/rpc";
import { isNoSender } from "../chain/sender";
import { TxPendingError } from "../chain/wallet";
import { createFakeChain, createFakeRelay, createFakeWallet } from "../fakes";
import {
  AllowanceUnreadError,
  AuthorizationKind,
  DIRECT_GRANT_HOLD_MS,
  DirectGrantInFlightError,
  GrantCancelledError,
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
 * successful receipt; without it, the send gets a hash and no receipt (still pending).
 */
function setup(opts: { walletKind?: WalletKind; mines?: boolean; unreadable?: () => boolean; receiptsUnreadable?: () => boolean } = {}) {
  const chain = createFakeChain();
  const relay = createFakeRelay({ chain, chainId: CHAIN.ETHEREUM });
  let n = 0;
  const wallet = createFakeWallet({
    chainId: CHAIN.ETHEREUM,
    onSend: (tx) => {
      const hash = `0x${(++n).toString(16).padStart(64, "0")}` as Hex;
      if (opts.mines !== false) {
        const { args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
        chain.allowances.set(`${CHAIN.ETHEREUM}:${BUYER}:${String(args[0]).toLowerCase()}`, args[1] as bigint);
        chain.receipts.set(hash.toLowerCase(), "success");
      }
      return hash;
    },
  });
  const reader: ChainReader = {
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
  };
  let clock = 0;
  const wait = {
    timeoutMs: 30,
    pollMs: 10,
    now: () => clock,
    sleep: async (ms: number) => {
      clock += ms;
    },
  };
  const grant = (review = reviewAttempt()) =>
    grantDirect({ auth: AUTH, cap: CAP, provider: wallet, account: BUYER, walletKind: opts.walletKind ?? "web3", reader, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: relay.fetchImpl, review, wait });
  const sends = () => wallet.requests.filter((r) => r.method === "eth_sendTransaction");
  const approvals = () =>
    wallet.sent.map((tx) => {
      const { functionName, args } = decodeFunctionData({ abi: ERC20_ABI, data: tx.data });
      return { to: tx.to.toLowerCase(), functionName, spender: String(args[0]).toLowerCase(), amount: args[1] as bigint };
    });
  return { chain, relay, wallet, grant, sends, approvals, signatures: () => wallet.requests.filter((r) => SIGNATURE_PROMPTS.has(r.method)) };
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

describe("a second approval while the first may still land", () => {
  it("is refused while the wallet holds the first one's prompt, in this tab or another", async () => {
    const s = setup();
    s.wallet.next = "hold";
    const first = s.grant();
    await handedOver(s);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    expect(s.sends()).toHaveLength(1);
    s.wallet.release();
    await first;
    expect(s.approvals()).toHaveLength(1);
  });

  it("is refused after a wallet error that doesn't prove nothing was sent, until the hold lapses", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    const s = setup({ mines: false });
    // Sent, then the wallet disconnected before handing back its hash.
    s.wallet.next = "lost";
    await expect(s.grant()).rejects.toMatchObject({ code: 4900 });
    expect(s.wallet.sent).toHaveLength(1);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    vi.setSystemTime(Date.now() + DIRECT_GRANT_HOLD_MS - 1);
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    expect(s.wallet.sent).toHaveLength(1);
    // No wallet holds a prompt that old: the allowance read decides again, and it is short.
    vi.setSystemTime(Date.now() + 2);
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    expect(s.wallet.sent).toHaveLength(2);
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
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    expect(JSON.parse(record()!)).toMatchObject({ hash: expect.stringMatching(/^0x0+1$/) });
    const refused = s.grant();
    await expect(refused).rejects.toBeInstanceOf(DirectGrantInFlightError);
    await expect(refused).rejects.toThrow("still confirming");
    expect(s.wallet.sent).toHaveLength(1);
    // It mines: the allowance covers the cap, and nothing more goes out.
    s.chain.receipts.set(`0x${"1".padStart(64, "0")}`, "success");
    s.chain.allowances.set(ALLOWANCE, CAP);
    await s.grant();
    expect(s.wallet.sent).toHaveLength(1);
    // The sale spends it; the next purchase's approval goes out, its receipt having released the first.
    s.chain.allowances.set(ALLOWANCE, 0n);
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    expect(s.wallet.sent).toHaveLength(2);
    expect(JSON.parse(record()!)).toMatchObject({ hash: expect.stringMatching(/^0x0+2$/) });
  });

  it("goes out again only once the sent one reverted", async () => {
    const s = setup({ mines: false });
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    s.chain.receipts.set(`0x${"1".padStart(64, "0")}`, "reverted");
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    expect(s.wallet.sent).toHaveLength(2);
  });

  it("is refused when the sent one's receipt can't be read, even though it mined", async () => {
    let down = false;
    const s = setup({ mines: false, receiptsUnreadable: () => down });
    await expect(s.grant()).rejects.toBeInstanceOf(TxPendingError);
    s.chain.receipts.set(`0x${"1".padStart(64, "0")}`, "reverted");
    down = true;
    await expect(s.grant()).rejects.toBeInstanceOf(DirectGrantInFlightError);
    expect(s.wallet.sent).toHaveLength(1);
  });
});
