import { encodeFunctionData, parseAbi, type Hex } from "viem";
import { describe, expect, it, vi } from "vitest";

import { COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI } from "../../checkout/chain/abi";
import { createShopContracts } from "../../checkout/chain/contracts";
import { CHAIN } from "../../model/chain";
import type { ManaWei, UsdCents } from "../../model/money";
import { ReviewEndedError } from "../../model/review";
import { latestOffChainMarketplace, manaToken } from "./contracts";
import { confirmIntent, intentProvider, IntentRefusedError, registerBoundSigner, type RequestProvider } from "./intentProvider";
import { setIntentMismatchReporter, type IntentMismatchReport } from "./intentReports";
import type { BidIntent, PurchaseIntent, PurchaseUnit, TransferIntent } from "./signingIntent";

const ACCOUNT = "0x00000000000000000000000000000000000000a1";
const ATTACKER = "0x00000000000000000000000000000000000000ee";
const FRIEND = "0x00000000000000000000000000000000000000f1";
const COLLECTION = "0x00000000000000000000000000000000000000c0";
const MARKET = latestOffChainMarketplace(CHAIN.POLYGON);
const MANA = manaToken(CHAIN.POLYGON).address;
const SALT = `0x${CHAIN.POLYGON.toString(16).padStart(64, "0")}`;
const EXPIRES_MS = Date.UTC(2027, 0, 1);
const PRICE = 10n ** 18n;

const bid: BidIntent = {
  kind: "bid",
  account: ACCOUNT,
  chainId: CHAIN.POLYGON,
  asset: { kind: "token", contract: COLLECTION, tokenId: 42n },
  priceWei: PRICE,
  expiresAtMs: EXPIRES_MS,
};

function bidTyped(price = PRICE, beneficiary = ACCOUNT): string {
  return JSON.stringify({
    types: {
      EIP712Domain: [
        { name: "name", type: "string" },
        { name: "version", type: "string" },
        { name: "verifyingContract", type: "address" },
        { name: "salt", type: "bytes32" },
      ],
      Trade: [
        { name: "checks", type: "Checks" },
        { name: "sent", type: "AssetWithoutBeneficiary[]" },
        { name: "received", type: "Asset[]" },
      ],
      Asset: [
        { name: "assetType", type: "uint256" },
        { name: "contractAddress", type: "address" },
        { name: "value", type: "uint256" },
        { name: "extra", type: "bytes" },
        { name: "beneficiary", type: "address" },
      ],
      AssetWithoutBeneficiary: [
        { name: "assetType", type: "uint256" },
        { name: "contractAddress", type: "address" },
        { name: "value", type: "uint256" },
        { name: "extra", type: "bytes" },
      ],
      Checks: [
        { name: "uses", type: "uint256" },
        { name: "expiration", type: "uint256" },
        { name: "effective", type: "uint256" },
        { name: "salt", type: "bytes32" },
        { name: "contractSignatureIndex", type: "uint256" },
        { name: "signerSignatureIndex", type: "uint256" },
        { name: "allowedRoot", type: "bytes32" },
        { name: "externalChecks", type: "ExternalCheck[]" },
      ],
      ExternalCheck: [
        { name: "contractAddress", type: "address" },
        { name: "selector", type: "bytes4" },
        { name: "value", type: "bytes" },
        { name: "required", type: "bool" },
      ],
    },
    domain: { name: MARKET.name, version: MARKET.version, verifyingContract: MARKET.address, salt: SALT },
    primaryType: "Trade",
    message: {
      checks: {
        uses: "1",
        expiration: String(EXPIRES_MS / 1000),
        effective: "1765000000",
        salt: `0x${"ab".repeat(32)}`,
        contractSignatureIndex: "0",
        signerSignatureIndex: "0",
        allowedRoot: `0x${"0".repeat(64)}`,
        externalChecks: [],
      },
      sent: [{ assetType: "1", contractAddress: MANA, value: price.toString(), extra: "0x" }],
      received: [{ assetType: "3", contractAddress: COLLECTION, value: "42", extra: "0x", beneficiary }],
    },
  });
}

function approveTyped(): string {
  const data = encodeFunctionData({ abi: parseAbi(["function approve(address spender, uint256 amount)"]), functionName: "approve", args: [MARKET.address, PRICE] });
  return JSON.stringify({ types: {}, domain: { verifyingContract: MANA, salt: SALT }, primaryType: "MetaTransaction", message: { nonce: "1", from: ACCOUNT, functionSignature: data } });
}

function wallet() {
  const request = vi.fn(async (args: { method: string; params?: unknown }): Promise<unknown> => (args.method === "eth_signTypedData_v4" ? "0xwallet" : [ACCOUNT]));
  return { request, on: vi.fn() } satisfies RequestProvider & { on: unknown };
}

const sign = (provider: RequestProvider, typed: unknown, from = ACCOUNT) => provider.request({ method: "eth_signTypedData_v4", params: [from, typed] });

// A wallet that signs without asking: it registers its bound entry, as the in-app wallet does.
function inAppWallet() {
  const inner = wallet();
  const signBound = vi.fn(async () => "0xbound");
  registerBoundSigner(inner, signBound);
  return { inner, signBound };
}

describe("an in-app wallet bound to a confirmed operation", () => {
  it("signs exactly what was confirmed, through its bound entry, never its plain request", async () => {
    const { inner, signBound } = inAppWallet();
    const confirmed = confirmIntent(bid);
    await expect(sign(intentProvider(inner, confirmed, () => true), bidTyped())).resolves.toBe("0xbound");
    expect(signBound).toHaveBeenCalledWith(ACCOUNT, JSON.parse(bidTyped()), confirmed);
    expect(inner.request).not.toHaveBeenCalled();
  });

  it("refuses other terms, another account, another kind, or an intent no screen confirmed", async () => {
    const { inner, signBound } = inAppWallet();
    await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(PRICE + 1n))).rejects.toBeInstanceOf(IntentRefusedError);
    await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(PRICE, ATTACKER))).rejects.toMatchObject({ code: 4100 });
    await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(), FRIEND)).rejects.toBeInstanceOf(IntentRefusedError);
    const transfer: TransferIntent = { kind: "transfer", account: ACCOUNT, chainId: CHAIN.POLYGON, contract: COLLECTION, tokenId: 42n, to: FRIEND };
    await expect(sign(intentProvider(inner, confirmIntent(transfer), () => true), bidTyped())).rejects.toBeInstanceOf(IntentRefusedError);
    await expect(sign(intentProvider(inner, bid as never, () => true), bidTyped())).rejects.toBeInstanceOf(IntentRefusedError);
    // A copy of a confirmed intent is not confirmed.
    await expect(sign(intentProvider(inner, { ...confirmIntent(bid) }, () => true), bidTyped())).rejects.toBeInstanceOf(IntentRefusedError);
    expect(signBound).not.toHaveBeenCalled();
    expect(inner.request).not.toHaveBeenCalled();
  });

  it("signs once per confirmation: a second signature through the same intent is refused", async () => {
    const { inner, signBound } = inAppWallet();
    const confirmed = confirmIntent(bid);
    await expect(sign(intentProvider(inner, confirmed, () => true), bidTyped())).resolves.toBe("0xbound");
    await expect(sign(intentProvider(inner, confirmed, () => true), bidTyped())).rejects.toBeInstanceOf(IntentRefusedError);
    expect(signBound).toHaveBeenCalledTimes(1);
  });

  it("keeps the confirmed terms as confirmed", () => {
    const confirmed = confirmIntent(bid);
    expect(Object.isFrozen(confirmed) && Object.isFrozen(confirmed.asset)).toBe(true);
  });

  it("refuses once the confirmation has ended, and drops a signature that comes back after it ended", async () => {
    const { inner, signBound } = inAppWallet();
    await expect(sign(intentProvider(inner, confirmIntent(bid), () => false), bidTyped())).rejects.toBeInstanceOf(ReviewEndedError);
    expect(signBound).not.toHaveBeenCalled();
    let live = true;
    signBound.mockImplementationOnce(async () => {
      live = false;
      return "0xlate";
    });
    await expect(sign(intentProvider(inner, confirmIntent(bid), () => live), bidTyped())).rejects.toBeInstanceOf(ReviewEndedError);
  });

  it("checks and signs one snapshot: the caller's object changed meanwhile changes nothing", async () => {
    const inner = wallet();
    const original = JSON.parse(bidTyped());
    let seen: unknown = null;
    registerBoundSigner(inner, async (_from, typed) => {
      // The caller swaps the payee while the signer works: what is signed is the copy that was checked.
      original.message.received[0].beneficiary = ATTACKER;
      seen = typed;
      return "0xbound";
    });
    await expect(intentProvider(inner, confirmIntent(bid), () => true).request({ method: "eth_signTypedData_v4", params: [ACCOUNT, original] })).resolves.toBe("0xbound");
    expect(seen).toEqual(JSON.parse(bidTyped()));
    expect(seen).not.toBe(original);
  });

  it("takes one bound entry per wallet", () => {
    const { inner } = inAppWallet();
    expect(() => registerBoundSigner(inner, async () => "0xother")).toThrow();
  });

  it("leaves everything else to the wallet: reads, approvals, its events", async () => {
    const { inner } = inAppWallet();
    const bound = intentProvider(inner, confirmIntent(bid), () => false);
    await expect(bound.request({ method: "eth_accounts" })).resolves.toEqual([ACCOUNT]);
    await expect(sign(bound, approveTyped())).resolves.toBe("0xwallet");
    const handler = () => undefined;
    bound.on("accountsChanged", handler);
    expect(inner.on).toHaveBeenCalledWith("accountsChanged", handler);
  });
});

describe("a browser wallet bound to a confirmed operation", () => {
  it("is asked as before, and a mismatch is reported, not refused", async () => {
    const inner = wallet();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    try {
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped())).resolves.toBe("0xwallet");
      expect(warn).not.toHaveBeenCalled();
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => false), bidTyped(PRICE + 1n))).resolves.toBe("0xwallet");
      expect(warn).toHaveBeenCalledWith("[shop] signing intent mismatch, asked of the browser wallet anyway: bid trade sent");
      const confirmed = confirmIntent(bid);
      await sign(intentProvider(inner, confirmed, () => true), bidTyped());
      await sign(intentProvider(inner, confirmed, () => true), bidTyped());
      expect(warn).toHaveBeenLastCalledWith("[shop] signing intent mismatch, asked of the browser wallet anyway: bid trade spent");
      expect(inner.request).toHaveBeenCalledTimes(4);
      // An object is forwarded as the copy that was checked; a string as it came.
      const original = JSON.parse(bidTyped());
      await sign(intentProvider(inner, confirmIntent(bid), () => true), original);
      const forwarded = (inner.request.mock.calls.at(-1)![0] as { params: unknown[] }).params[1];
      expect(forwarded).toEqual(original);
      expect(forwarded).not.toBe(original);
    } finally {
      warn.mockRestore();
    }
  });

  it("counts each mismatch once, by its three names, and is still asked", async () => {
    const inner = wallet();
    const reports: IntentMismatchReport[] = [];
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    setIntentMismatchReporter((report) => reports.push(report));
    try {
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped())).resolves.toBe("0xwallet");
      expect(reports).toEqual([]);
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(PRICE + 1n))).resolves.toBe("0xwallet");
      // Exactly the operation, the typed data's kind and the part that differed: no price, address or token.
      expect(reports).toEqual([{ intent: "bid", kind: "trade", reason: "sent" }]);
      const notConfirmed = { ...bid } as unknown as Parameters<typeof intentProvider>[1];
      await expect(sign(intentProvider(inner, notConfirmed, () => true), bidTyped())).resolves.toBe("0xwallet");
      expect(reports.at(-1)).toEqual({ intent: "bid", kind: "trade", reason: "unconfirmed" });
      // A kind no screen makes is counted as unknown, never passed through as text.
      const odd = { ...bid, kind: "0x00000000000000000000000000000000000000ee" } as unknown as Parameters<typeof intentProvider>[1];
      await expect(sign(intentProvider(inner, odd, () => true), bidTyped())).resolves.toBe("0xwallet");
      expect(reports.at(-1)).toEqual({ intent: "unknown", kind: "trade", reason: "unconfirmed" });
      expect(reports).toHaveLength(3);
      expect(inner.request).toHaveBeenCalledTimes(4);
    } finally {
      setIntentMismatchReporter(null);
      warn.mockRestore();
    }
  });

  it("is still asked when the reporter fails", async () => {
    const inner = wallet();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    setIntentMismatchReporter(() => {
      throw new Error("telemetry down");
    });
    try {
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(PRICE + 1n))).resolves.toBe("0xwallet");
      expect(inner.request).toHaveBeenCalledTimes(1);
    } finally {
      setIntentMismatchReporter(null);
      warn.mockRestore();
    }
  });

  it("is never counted for an in-app wallet: its mismatch is refused instead", async () => {
    const { inner } = inAppWallet();
    const reports: IntentMismatchReport[] = [];
    setIntentMismatchReporter((report) => reports.push(report));
    try {
      await expect(sign(intentProvider(inner, confirmIntent(bid), () => true), bidTyped(PRICE + 1n))).rejects.toBeInstanceOf(IntentRefusedError);
      expect(reports).toEqual([]);
    } finally {
      setIntentMismatchReporter(null);
    }
  });
});

describe("a purchase bound to its units", () => {
  const BOOK = createShopContracts(() => null).requireContracts(CHAIN.POLYGON);
  const MANAGER = BOOK.creditsManager!;
  const STORE = BOOK.collectionStore!;
  const OTHER = "0x00000000000000000000000000000000000000c1";

  /** A mint of `collection`'s item 5, paid with Credits through the CreditsManager, as the in-app wallet is asked it. */
  function minted(collection = COLLECTION): string {
    const buy = encodeFunctionData({ abi: COLLECTION_STORE_ABI, functionName: "buy", args: [[{ collection: collection as Hex, ids: [5n], prices: [PRICE], beneficiaries: [ACCOUNT] }]] });
    const data = encodeFunctionData({
      abi: CREDITS_MANAGER_ABI,
      functionName: "useCredits",
      args: [
        {
          credits: [{ value: PRICE, expiresAt: 2_000_000_000n, salt: `0x${"01".padStart(64, "0")}` }],
          creditsSignatures: [`0x${"33".repeat(65)}`],
          externalCall: { target: STORE.address, selector: buy.slice(0, 10) as Hex, data: `0x${buy.slice(10)}`, expiresAt: 2_000_000_000n, salt: `0x${"44".repeat(32)}` },
          customExternalCallSignature: "0x",
          maxUncreditedValue: 0n,
          maxCreditedValue: PRICE,
        },
      ],
    });
    return JSON.stringify({
      types: {
        EIP712Domain: [
          { name: "name", type: "string" },
          { name: "version", type: "string" },
          { name: "verifyingContract", type: "address" },
          { name: "salt", type: "bytes32" },
        ],
        MetaTransaction: [
          { name: "nonce", type: "uint256" },
          { name: "from", type: "address" },
          { name: "functionData", type: "bytes" },
        ],
      },
      domain: { name: MANAGER.name, version: MANAGER.version, verifyingContract: MANAGER.address, salt: SALT },
      primaryType: "MetaTransaction",
      message: { nonce: "7", from: ACCOUNT, functionData: data },
    });
  }

  const unit = (collection: string): PurchaseUnit => ({
    venue: "store",
    contract: STORE.address,
    asset: { kind: "item", contract: collection, itemId: 5n },
    method: "credits",
    quote: { method: "credits", quoted: 120 as UsdCents },
    usdQuote: null,
    manaQuote: { method: "mana", amount: PRICE as ManaWei },
    coupon: null,
    bundle: false,
    manaFromWallet: 0n,
  });
  // A cart of two groups: one mint each.
  const cart: PurchaseIntent = { kind: "purchase", account: ACCOUNT, chainId: CHAIN.POLYGON, manager: MANAGER.address, units: [unit(COLLECTION), unit(OTHER)] };

  it("signs each unit once, a call at a time, and refuses a call for units already signed as signed", async () => {
    const { inner, signBound } = inAppWallet();
    const confirmed = confirmIntent(cart);
    const bound = intentProvider(inner, confirmed, () => true);
    await expect(sign(bound, minted())).resolves.toBe("0xbound");
    await expect(sign(bound, minted())).rejects.toThrow("This was already signed once.");
    await expect(sign(bound, minted(OTHER))).resolves.toBe("0xbound");
    await expect(sign(bound, minted(OTHER))).rejects.toThrow("This was already signed once.");
    expect(signBound).toHaveBeenCalledTimes(2);
    expect(Object.isFrozen(confirmed.units) && Object.isFrozen(confirmed.units[0]) && Object.isFrozen(confirmed.units[0]!.asset)).toBe(true);
  });

  it("keeps a failed signature's units used, and uses none for a call it refuses", async () => {
    const { inner, signBound } = inAppWallet();
    const bound = intentProvider(inner, confirmIntent(cart), () => true);
    signBound.mockRejectedValueOnce(new Error("signer down"));
    await expect(sign(bound, minted())).rejects.toThrow("signer down");
    // It may have been made: that mint is not signed again under this confirmation.
    await expect(sign(bound, minted())).rejects.toThrow("This was already signed once.");
    // A call for no unit is refused and uses nothing: the other group still signs.
    await expect(sign(bound, minted("0x00000000000000000000000000000000000000c2"))).rejects.toThrow("This isn't what you confirmed");
    await expect(sign(bound, minted(OTHER))).resolves.toBe("0xbound");
  });

  it("signs again under a new confirmation of the units left (a cart's Resume)", async () => {
    const { inner, signBound } = inAppWallet();
    const first = intentProvider(inner, confirmIntent(cart), () => true);
    await expect(sign(first, minted())).resolves.toBe("0xbound");
    signBound.mockRejectedValueOnce(new Error("declined"));
    await expect(sign(first, minted(OTHER))).rejects.toThrow("declined");
    // Resume confirms the unfinished group alone: its call signs, the finished one's does not.
    const resumed = intentProvider(inner, confirmIntent({ ...cart, units: [unit(OTHER)] }), () => true);
    await expect(sign(resumed, minted())).rejects.toThrow("This isn't what you confirmed");
    await expect(sign(resumed, minted(OTHER))).resolves.toBe("0xbound");
  });

  it("marks the units a browser wallet is asked for, and reports what fits none", async () => {
    const inner = wallet();
    const reports: IntentMismatchReport[] = [];
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    setIntentMismatchReporter((report) => reports.push(report));
    try {
      const bound = intentProvider(inner, confirmIntent(cart), () => true);
      await expect(sign(bound, minted())).resolves.toBe("0xwallet");
      expect(reports).toEqual([]);
      await expect(sign(bound, minted())).resolves.toBe("0xwallet");
      expect(reports).toEqual([{ intent: "purchase", kind: "purchase", reason: "spent" }]);
      await expect(sign(bound, minted("0x00000000000000000000000000000000000000c2"))).resolves.toBe("0xwallet");
      expect(reports.at(-1)).toEqual({ intent: "purchase", kind: "purchase", reason: "units" });
      // The call that fit nothing marked nothing: the other group's is still its own.
      await expect(sign(bound, minted(OTHER))).resolves.toBe("0xwallet");
      expect(reports).toHaveLength(2);
    } finally {
      setIntentMismatchReporter(null);
      warn.mockRestore();
    }
  });
});
