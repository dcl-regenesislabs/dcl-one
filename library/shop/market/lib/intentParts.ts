// The pieces the signing-intent checks share (`signingIntent.ts`, `purchaseIntent.ts`): the mismatch they throw, and
// strict readers of typed-data values as a signer hashes them.

import type { Hex } from "viem";

/** The item a trade lists, bids for or sells: a minted token (a resale), or a collection item (a primary sale, a mint). */
export type IntentAsset =
  | { kind: "token"; contract: string; tokenId: bigint; /** The estate fingerprint the trade carries, if any. */ extra?: Hex }
  | { kind: "item"; contract: string; itemId: bigint };

/** The part of the typed data that differs from the intent: for reports, never shown to the account. */
export type MismatchReason =
  | "kind"
  | "domain"
  | "types"
  | "message"
  | "sent"
  | "received"
  | "uses"
  | "expiration"
  | "allowedRoot"
  | "externalChecks"
  | "checks"
  | "contract"
  | "from"
  | "call"
  /** A purchase: the call settles something no confirmed unit left matches (an item, a price, a coupon, a recipient). */
  | "units"
  /** A purchase or a NAME: the Credits envelope spends otherwise than confirmed (credited, from the wallet, its credits). */
  | "credits"
  /** The confirmed intent itself is not one a purchase can be held to (no units, a malformed coupon or account). */
  | "intent";

/** The typed data is not what the account confirmed. */
export class IntentMismatchError extends Error {
  override name = "IntentMismatchError";
  constructor(readonly reason: MismatchReason) {
    super("This isn't what you confirmed, so nothing was signed.");
  }
}

export const ASSET_TYPE = { ERC20: 1n, USD_PEGGED_MANA: 2n, ERC721: 3n, COLLECTION_ITEM: 4n } as const;
export const ZERO_ADDRESS = "0x0000000000000000000000000000000000000000";
export const ZERO_WORD = `0x${"0".repeat(64)}`;

export const DOMAIN_FIELDS = ["name", "version", "verifyingContract", "salt"] as const;
export const DOMAIN_TYPES = [
  { name: "name", type: "string" },
  { name: "version", type: "string" },
  { name: "verifyingContract", type: "address" },
  { name: "salt", type: "bytes32" },
] as const;

const UINT = /^\d{1,78}$/;
export const HEX = /^0x([0-9a-fA-F]{2})*$/;
export const WORD = /^0x[0-9a-fA-F]{64}$/;
export const ADDRESS = /^0x[0-9a-fA-F]{40}$/;

export function mismatch(reason: MismatchReason): never {
  throw new IntentMismatchError(reason);
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Exactly `keys`, no more, each present. */
export function hasExactly(value: unknown, keys: readonly string[]): value is Record<string, unknown> {
  return isRecord(value) && Object.keys(value).length === keys.length && keys.every((key) => key in value);
}

export const lower = (value: unknown): string => (typeof value === "string" ? value.toLowerCase() : "");

/** A uint256 as the signer will hash it: a decimal string, a number or a bigint. Null when it is none of those. */
export function uint(value: unknown): bigint | null {
  if (typeof value === "bigint") return value >= 0n ? value : null;
  if (typeof value === "number") return Number.isSafeInteger(value) && value >= 0 ? BigInt(value) : null;
  if (typeof value === "string" && UINT.test(value)) return BigInt(value);
  return null;
}

/** Empty bytes, written either way the builders write them. */
export const emptyBytes = (value: unknown): boolean => value === "0x" || value === "";

export function sameFields(fields: unknown, expected: readonly { name: string; type: string }[]): boolean {
  return (
    Array.isArray(fields) &&
    fields.length === expected.length &&
    fields.every((f, i) => hasExactly(f, ["name", "type"]) && f.name === expected[i]!.name && f.type === expected[i]!.type)
  );
}

export function chainSalt(chainId: number): string {
  return `0x${chainId.toString(16).padStart(64, "0")}`;
}
