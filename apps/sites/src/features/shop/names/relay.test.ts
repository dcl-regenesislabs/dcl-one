// @vitest-environment jsdom
import "../test-setup";
// A managed (web2) session registers a NAME with credits: its in-app wallet only signs, so useCredits
// goes out as a relayed meta-transaction on the CreditsManager and the wallet itself sends nothing.

import { reviewAttempt } from "@shop/model/review";
import { decodeFunctionData, type Hex } from "viem";
import { describe, expect, it, vi } from "vitest";

import type { Eip1193Provider } from "@web-core/auth/eip1193";
import { requireContracts } from "@/data/lib/shop/checkout/chain/contracts";
import { OFFCHAIN_META_TX_ABI } from "@shop/checkout/chain/abi";
import { createFakeChain, createFakeRelay, createFakeWallet } from "@dcl/one-ui/apps/shop/checkout/fakes";
import { CHAIN } from "@shop/model/chain";
import { confirmIntent, intentProvider, registerBoundSigner } from "@shop/market/lib/intentProvider";
import { NAME_ROUTE_SELECTOR, nameRouteBinding } from "@shop/market/lib/purchaseIntent";
import { NAME_PRICE_WEI } from "@shop/names/name";
import { buildNameUseCreditsArgs, relayedUseCreditsSubmitter, type NameUseCreditsArgs } from "./names";

// The book lists no NAME executor until the registry does: here one is paired with the Shop's Polygon CreditsManager.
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

const ARGS: NameUseCreditsArgs = {
  credits: [{ value: "1000", expiresAt: 2_000_000_000, salt: `0x${"01".repeat(32)}` }],
  creditsSignatures: ["0x5151"],
  externalCall: { target: "0x000000000000000000000000000000000000e0e0", selector: "0x11223344", data: "0x", expiresAt: 2_000_000_000, salt: "0x01" },
  customExternalCallSignature: "0x",
  maxUncreditedValue: "0",
  maxCreditedValue: "1000",
};

/** Only what an in-app wallet answers: its account and EIP-712 signatures. */
function inAppWallet(): Eip1193Provider & { methods: string[] } {
  const wallet = createFakeWallet();
  const methods: string[] = [];
  return {
    methods,
    async request(args) {
      methods.push(args.method);
      if (args.method === "eth_accounts" || args.method === "eth_signTypedData_v4") return wallet.request(args);
      throw Object.assign(new Error(`unsupported ${args.method}`), { code: 4200 });
    },
  };
}

describe("relayedUseCreditsSubmitter", () => {
  const manager = requireContracts(CHAIN.POLYGON).creditsManager!;

  it("signs useCredits as a meta-transaction and hands it to the relay; nothing is sent by the wallet", async () => {
    const chain = createFakeChain();
    const relay = createFakeRelay({ chain });
    const wallet = inAppWallet();
    const submit = relayedUseCreditsSubmitter(wallet, { reader: chain, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: relay.fetchImpl });
    const hash = await submit({ review: reviewAttempt(), chainId: CHAIN.POLYGON, manager: manager.address, buyer: "0x0000000000000000000000000000000000000b0b", args: ARGS });
    expect(hash).toMatch(/^0x[0-9a-f]{64}$/);
    expect(wallet.methods).toEqual(["eth_signTypedData_v4"]);
    expect(relay.posts).toHaveLength(1);
    const [to, data] = (relay.posts[0] as { transactionData: { params: [string, Hex] } }).transactionData.params;
    expect(to.toLowerCase()).toBe(manager.address.toLowerCase());
    expect(decodeFunctionData({ abi: OFFCHAIN_META_TX_ABI, data }).functionName).toBe("executeMetaTransaction");
  });

  it("refuses a credit that names an unknown manager, and reports an unreachable relay as unobservable", async () => {
    const chain = createFakeChain();
    const wallet = inAppWallet();
    const unknown = relayedUseCreditsSubmitter(wallet, { reader: chain, fetchImpl: createFakeRelay().fetchImpl });
    await expect(unknown({ review: reviewAttempt(), chainId: CHAIN.POLYGON, manager: "0x000000000000000000000000000000000000c0de", buyer: "0x0000000000000000000000000000000000000b0b", args: ARGS })).rejects.toThrow(/Credits manager/);
    const down = relayedUseCreditsSubmitter(wallet, { reader: chain, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: createFakeRelay({ mode: "down" }).fetchImpl });
    await expect(down({ review: reviewAttempt(), chainId: CHAIN.POLYGON, manager: manager.address, buyer: "0x0000000000000000000000000000000000000b0b", args: ARGS })).rejects.toMatchObject({ name: "RelayerUnreachableError" });
  });
});

describe("an email account's NAME, signed only against what the buyer confirmed", () => {
  const manager = requireContracts(CHAIN.POLYGON).creditsManager!;
  const BUYER = "0x0000000000000000000000000000000000000b0b";
  const MANA = 10n ** 18n;
  const NAME = "DclOne1";
  const ROUTE = {
    externalCall: { target: "0x000000000000000000000000000000000000e0e0", selector: NAME_ROUTE_SELECTOR, data: "0x", expiresAt: 2_000_000_000, salt: `${nameRouteBinding(NAME, BUYER)}${"02".repeat(16)}` },
    customExternalCallSignature: `0x${"66".repeat(65)}`,
  } as Parameters<typeof buildNameUseCreditsArgs>[1];
  const credit = (available: bigint) => ({ id: `0x${"ab".repeat(32)}`, amount: available.toString(), availableAmount: available.toString(), expiresAt: 2_000_000_000, signature: "0x5151", contract: manager.address });

  /** Submits the NAME's useCredits for a credit of `available`, through an in-app wallet bound to `manaWei` of MANA. */
  async function submitted(available: bigint, manaWei: bigint) {
    const chain = createFakeChain();
    const relay = createFakeRelay({ chain });
    const wallet = createFakeWallet();
    const signBound = vi.fn(async () => `0x${"11".repeat(64)}1b`);
    registerBoundSigner(wallet, signBound);
    const confirmed = confirmIntent({ kind: "name", account: BUYER, chainId: CHAIN.POLYGON, manager: manager.address.toLowerCase(), priceWei: NAME_PRICE_WEI, manaWei, name: NAME });
    const submit = relayedUseCreditsSubmitter(intentProvider(wallet, confirmed, () => true), { reader: chain, relayerUrl: "https://node.test/transactions-api/v1", fetchImpl: relay.fetchImpl });
    const sent = submit({ review: reviewAttempt(), chainId: CHAIN.POLYGON, manager: manager.address, buyer: BUYER, args: buildNameUseCreditsArgs(credit(available), ROUTE) });
    return { sent, signBound, relay };
  }

  it("Credits alone: signs the NAME's price, with nothing from the wallet", async () => {
    const { sent, signBound, relay } = await submitted(NAME_PRICE_WEI + 2n * MANA, 0n);
    await expect(sent).resolves.toMatch(/^0x[0-9a-f]{64}$/);
    expect(signBound).toHaveBeenCalledTimes(1);
    expect(relay.posts).toHaveLength(1);
  });

  it("Credits alone with a credit worth less than the price: refused before signing, as MANA nobody confirmed", async () => {
    // The node's credit covers the whole price for a Credits-only NAME; were it short, useCredits would take the rest from
    // the wallet, which the buyer never confirmed.
    const short = await submitted(NAME_PRICE_WEI - 1n, 0n);
    await expect(short.sent).rejects.toMatchObject({ reason: "signing-failed", message: "This isn't what you confirmed, so nothing was signed." });
    expect(short.signBound).not.toHaveBeenCalled();
    expect(short.relay.posts).toHaveLength(0);
  });

  it("Credits and MANA: signs a gap the node's rounding made smaller than the MANA shown, and refuses one wei more", async () => {
    // The buyer was shown 40 MANA; the node's credit covers a little more than 60, so the gap is a little under 40.
    const shown = 40n * MANA;
    const rounded = await submitted(NAME_PRICE_WEI - shown + 7n, shown);
    await expect(rounded.sent).resolves.toMatch(/^0x[0-9a-f]{64}$/);
    expect(rounded.signBound).toHaveBeenCalledTimes(1);
    const exact = await submitted(NAME_PRICE_WEI - shown, shown);
    await expect(exact.sent).resolves.toMatch(/^0x[0-9a-f]{64}$/);
    const more = await submitted(NAME_PRICE_WEI - shown - 1n, shown);
    // Refused before the signer is asked, and failed as a signature the relay never got.
    await expect(more.sent).rejects.toMatchObject({ reason: "signing-failed", message: "This isn't what you confirmed, so nothing was signed." });
    expect(more.signBound).not.toHaveBeenCalled();
    expect(more.relay.posts).toHaveLength(0);
  });
});
