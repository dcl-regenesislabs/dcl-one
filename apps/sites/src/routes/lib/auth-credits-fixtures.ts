// Test fixtures: a credits purchase as the Explorer builds one, a `useCredits` MetaTransaction spending one credit on one
// marketplace trade (or a store buy), with every part overridable to build the shapes the screen must not stand in for.
import { encodeFunctionData } from "viem";
import { privateKeyToAccount } from "viem/accounts";

import { CREDITS_MANAGER_ABI, MARKETPLACE_ACCEPT_ABI, STORE_BUY_ABI } from "./auth-credits-abis";

/** The buyer's wallet: a throwaway test key, so a phone wallet in a test can sign as the buyer. */
export const BUYER_WALLET = privateKeyToAccount(`0x${"ab".repeat(32)}`);
export const BUYER = BUYER_WALLET.address.toLowerCase();
export const SELLER = "0x00000000000000000000000000000000005e11e7";
export const COLLECTION = "0x00000000000000000000000000000000000c011e";
export const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
export const CREDITS_MANAGER = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
export const MARKETPLACE_V3 = "0xe38ef22abe871513555cba89adfe45ab4f548ada";
export const COLLECTION_STORE = "0x214ffc0f0103735728dc66b61a22e4f163e275ae";
// The same contracts on Amoy, where the testnet sites buy.
export const AMOY_MANA = "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0";
export const AMOY_CREDITS_MANAGER = "0x8052a560e6e6ac86eeb7e711a4497f639b322fb3";
export const AMOY_MARKETPLACE_V3 = "0x36fd1434a6c4b8ade80c9847c1d15033ce34488c";
export const CREDIT_SALT = `0x${"5a".repeat(32)}`;
export const NOW_SECONDS = 1_800_000_000;
export const ZERO_BYTES32 = `0x${"0".repeat(64)}`;

type Asset = { assetType: bigint; contractAddress: string; value: bigint; beneficiary: string; extra: `0x${string}` };

export type TradeOverrides = {
  signer?: string;
  allowedRoot?: string;
  allowedProof?: string[];
  externalChecks?: Array<{ contractAddress: string; selector: string; value: string; required: boolean }>;
  expiration?: bigint;
  effective?: bigint;
  uses?: bigint;
  sent?: Asset[];
  received?: Asset[];
};

export function trade(overrides: TradeOverrides = {}) {
  return {
    signer: overrides.signer ?? SELLER,
    signature: `0x${"ab".repeat(65)}`,
    checks: {
      uses: overrides.uses ?? 1n,
      expiration: overrides.expiration ?? BigInt(NOW_SECONDS + 3600),
      effective: overrides.effective ?? BigInt(NOW_SECONDS - 60),
      salt: ZERO_BYTES32,
      contractSignatureIndex: 0n,
      signerSignatureIndex: 0n,
      allowedRoot: overrides.allowedRoot ?? ZERO_BYTES32,
      allowedProof: overrides.allowedProof ?? [],
      externalChecks: overrides.externalChecks ?? [],
    },
    sent: overrides.sent ?? [{ assetType: 4n, contractAddress: COLLECTION, value: 7n, beneficiary: BUYER, extra: "0x" as const }],
    received: overrides.received ?? [
      // USD-pegged: 5e17 USD wei is $0.50, five credits.
      { assetType: 2n, contractAddress: POLYGON_MANA, value: 5n * 10n ** 17n, beneficiary: SELLER, extra: "0x" as const },
    ],
  };
}

export function acceptCall(trades: unknown[] = [trade()]): `0x${string}` {
  return encodeFunctionData({ abi: MARKETPLACE_ACCEPT_ABI, functionName: "accept", args: [trades] } as never);
}

export function storeBuyCall(items: unknown[] = [{ collection: COLLECTION, ids: [7n], prices: [10n ** 18n], beneficiaries: [BUYER] }]) {
  return encodeFunctionData({ abi: STORE_BUY_ABI, functionName: "buy", args: [items] } as never);
}

export type CreditsCallOverrides = {
  credits?: Array<{ value: bigint; expiresAt: bigint; salt: string }>;
  creditsSignatures?: string[];
  target?: string;
  externalCallData?: `0x${string}`;
  customExternalCallSignature?: string;
  maxUncreditedValue?: bigint;
  maxCreditedValue?: bigint;
};

export function creditsCall(overrides: CreditsCallOverrides = {}): `0x${string}` {
  const inner = overrides.externalCallData ?? acceptCall();
  return encodeFunctionData({
    abi: CREDITS_MANAGER_ABI,
    functionName: "useCredits",
    args: [
      {
        credits: overrides.credits ?? [{ value: 10n ** 19n, expiresAt: BigInt(NOW_SECONDS + 600), salt: CREDIT_SALT }],
        creditsSignatures: overrides.creditsSignatures ?? [`0x${"cd".repeat(65)}`],
        externalCall: {
          target: overrides.target ?? MARKETPLACE_V3,
          selector: inner.slice(0, 10),
          data: `0x${inner.slice(10)}`,
          expiresAt: BigInt(NOW_SECONDS + 600),
          salt: ZERO_BYTES32,
        },
        customExternalCallSignature: overrides.customExternalCallSignature ?? "0x",
        maxUncreditedValue: overrides.maxUncreditedValue ?? 0n,
        maxCreditedValue: overrides.maxCreditedValue ?? 6n * 10n ** 18n,
      },
    ],
  } as never);
}

/**
 * The typed data the Explorer asks the page to sign for `functionData`, as decentraland-transactions builds it: for the
 * Credits contract on Polygon, or on Amoy. The chain is in the domain's salt; the domain names no chainId.
 */
export function creditsTypedData(functionData: string = creditsCall(), from: string = BUYER, chainId: 137 | 80002 = 137) {
  return {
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
    domain: {
      name: "Decentraland Credits",
      version: "1.0.0",
      verifyingContract: chainId === 137 ? CREDITS_MANAGER : AMOY_CREDITS_MANAGER,
      salt: `0x${chainId.toString(16).padStart(64, "0")}`,
    },
    primaryType: "MetaTransaction",
    message: { nonce: 3, from, functionData },
  };
}
