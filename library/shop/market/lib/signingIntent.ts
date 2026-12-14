// What an account confirmed on a screen, for a signer that asks the account nothing (an email account's in-app wallet)
// to sign that and nothing else. A screen builds the intent from what it showed when the account confirmed; the signer
// reads the typed data it is about to sign and refuses it unless every field that moves an asset is the confirmed one:
//
//  - a `Trade` on one of Decentraland's off-chain marketplaces (a listing or a bid): exactly the confirmed item and
//    price, paid to the confirmed beneficiary, for the confirmed number of uses, expiring no later than confirmed,
//    open to anyone (no allow-list root) and with no external checks;
//  - a meta-transaction NFT transfer: exactly the confirmed token of the confirmed collection, from the account to the
//    confirmed recipient;
//  - a purchase (a mint, a listing bought, paid with Credits, MANA or both) or a NAME bought with Credits: what
//    `purchaseIntent.ts` reads.
//
// `boundKind` names the typed data that may be signed only against an intent, so the signer can refuse it when none was
// given. The checks are pure: no reads, no clock.

import { decodeFunctionData, parseAbi, type Hex } from "viem";

import type { ChainId } from "../../model/chain";
import { deployedOffChainMarketplaces, manaToken } from "./contracts";
import {
  ASSET_TYPE,
  chainSalt,
  DOMAIN_FIELDS,
  DOMAIN_TYPES,
  emptyBytes,
  hasExactly,
  HEX,
  isRecord,
  lower,
  mismatch,
  sameFields,
  uint,
  WORD,
  ZERO_ADDRESS,
  ZERO_WORD,
  type IntentAsset,
} from "./intentParts";
import { checkName, checkPurchase, isCreditedPublication, PURCHASE_SELECTORS, type NameIntent, type PurchaseIntent } from "./purchaseIntent";

export { IntentMismatchError, type IntentAsset, type MismatchReason } from "./intentParts";
export type { NameIntent, PurchaseIntent, PurchaseUnit } from "./purchaseIntent";

/** What the trade receives: MANA, MANA priced in USD (wei of USD), or nothing (a free item). */
export type IntentPrice = { kind: "mana"; wei: bigint } | { kind: "usdPegged"; wei: bigint } | { kind: "free" };

export type ListingIntent = {
  kind: "listing";
  /** The account that signs, lowercase. */
  account: string;
  chainId: ChainId;
  asset: IntentAsset;
  price: IntentPrice;
  /** Who is paid: the account, or the beneficiary a creator chose. Ignored for a free item. */
  beneficiary: string;
  uses: number;
  /** The latest expiry confirmed, in ms. */
  expiresAtMs: number;
};

export type BidIntent = {
  kind: "bid";
  account: string;
  chainId: ChainId;
  asset: IntentAsset;
  priceWei: bigint;
  expiresAtMs: number;
};

export type TransferIntent = {
  kind: "transfer";
  account: string;
  chainId: ChainId;
  /** The token's collection, lowercase. */
  contract: string;
  tokenId: bigint;
  /** The recipient, lowercase. */
  to: string;
};

export type SigningIntent = ListingIntent | BidIntent | TransferIntent | PurchaseIntent | NameIntent;

const TRADE_TYPES = {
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
} as const;

// The calls that move an NFT: `transferFrom`, both `safeTransferFrom` overloads, and ERC721CollectionV2's batch
// transfers. Each is signed only against an intent; an intent names one token, so a batch is never signed.
const TRANSFERS = parseAbi([
  "function transferFrom(address from, address to, uint256 tokenId)",
  "function safeTransferFrom(address from, address to, uint256 tokenId)",
  "function safeTransferFrom(address from, address to, uint256 tokenId, bytes data)",
  "function batchTransferFrom(address from, address to, uint256[] tokenIds)",
  "function safeBatchTransferFrom(address from, address to, uint256[] tokenIds, bytes data)",
]);
const TRANSFER_SELECTORS: ReadonlySet<string> = new Set(["0x23b872dd", "0x42842e0e", "0xb88d4fde", "0xf3993d11", "0x28cfbd46"]);
// The older Polygon venues' order, bid and purchase: MarketplaceV2's `createOrder` (both overloads), BidV2's `placeBid`
// (both overloads), and MarketplaceV2's `executeOrder` and `safeExecuteOrder`. A listing, a bid or a purchase, so never
// signed without an intent; and no intent describes them (the Shop lists, bids and buys on the off-chain marketplace and
// the store, and buys a legacy order only from a browser wallet, which sends it itself), so they are never signed at all.
const LEGACY_SELECTORS: ReadonlySet<string> = new Set(["0x6f652e1a", "0xa1ba444d", "0x81281be8", "0xac063725", "0xae7b0333", "0x9b214f77"]);

/**
 * Typed data signed only against an intent. `legacy`: an older venue's order, bid or purchase, which no intent signs.
 * `purchase`: a call that buys (`purchaseIntent.ts`), by its selector, whichever contract the domain names.
 */
export type BoundKind = "trade" | "transfer" | "legacy" | "purchase";

/**
 * The typed data must be signed only against an intent: a `Trade`, a meta-transaction whose call moves an NFT, one that
 * places an order, a bid or a purchase on an older venue (`legacy`, which no intent matches), or one that buys. A
 * creator's publication paid with a credit buys nothing and has no intent yet (`isCreditedPublication`).
 */
export function boundKind(typedData: unknown): BoundKind | null {
  if (!isRecord(typedData)) return null;
  if (typedData.primaryType === "Trade") return "trade";
  if (typedData.primaryType === "MetaTransaction" && isRecord(typedData.message)) {
    for (const field of ["functionData", "functionSignature"]) {
      const call = typedData.message[field];
      if (typeof call !== "string") continue;
      const selector = call.slice(0, 10).toLowerCase();
      if (TRANSFER_SELECTORS.has(selector)) return "transfer";
      if (LEGACY_SELECTORS.has(selector)) return "legacy";
      if (PURCHASE_SELECTORS.has(selector)) return isCreditedPublication(typedData) ? null : "purchase";
    }
  }
  return null;
}

function checkTradeDomain(domain: unknown, chainId: ChainId): void {
  if (!hasExactly(domain, DOMAIN_FIELDS)) mismatch("domain");
  const venue = deployedOffChainMarketplaces(chainId).find((m) => m.address === lower(domain.verifyingContract));
  if (!venue || domain.name !== venue.name || domain.version !== venue.version || lower(domain.salt) !== chainSalt(chainId)) mismatch("domain");
}

function checkTradeTypes(types: unknown): void {
  if (!isRecord(types)) mismatch("types");
  // Wallets derive the domain's type from the domain when it is left out; written, it must be the domain's.
  if ("EIP712Domain" in types && !sameFields(types.EIP712Domain, DOMAIN_TYPES)) mismatch("types");
  const names = Object.keys(types).filter((name) => name !== "EIP712Domain");
  const expected = Object.keys(TRADE_TYPES);
  if (names.length !== expected.length) mismatch("types");
  for (const name of expected) {
    if (!sameFields(types[name], TRADE_TYPES[name as keyof typeof TRADE_TYPES])) mismatch("types");
  }
}

/** One asset of `sent` (no beneficiary) or `received` (with one), as the intent names it. */
function isAsset(value: unknown, asset: IntentAsset, beneficiary: string | null): boolean {
  const keys = beneficiary === null ? ["assetType", "contractAddress", "value", "extra"] : ["assetType", "contractAddress", "value", "extra", "beneficiary"];
  if (!hasExactly(value, keys)) return false;
  if (beneficiary !== null && lower(value.beneficiary) !== beneficiary) return false;
  if (lower(value.contractAddress) !== asset.contract.toLowerCase()) return false;
  if (asset.kind === "token") {
    const extra = asset.extra ?? "0x";
    const sameExtra = extra === "0x" ? emptyBytes(value.extra) : lower(value.extra) === extra.toLowerCase();
    return uint(value.assetType) === ASSET_TYPE.ERC721 && uint(value.value) === asset.tokenId && sameExtra;
  }
  return uint(value.assetType) === ASSET_TYPE.COLLECTION_ITEM && uint(value.value) === asset.itemId && emptyBytes(value.extra);
}

/** MANA (or MANA priced in USD) of exactly `wei`, to `beneficiary` (null: an asset sent, with none). */
function isMana(value: unknown, chainId: ChainId, assetType: bigint, wei: bigint, beneficiary: string | null): boolean {
  const keys = beneficiary === null ? ["assetType", "contractAddress", "value", "extra"] : ["assetType", "contractAddress", "value", "extra", "beneficiary"];
  if (!hasExactly(value, keys)) return false;
  if (beneficiary !== null && lower(value.beneficiary) !== beneficiary) return false;
  return (
    uint(value.assetType) === assetType &&
    lower(value.contractAddress) === manaToken(chainId).address &&
    uint(value.value) === wei &&
    emptyBytes(value.extra)
  );
}

function checkChecks(checks: unknown, uses: number, expiresAtMs: number): void {
  if (!hasExactly(checks, TRADE_TYPES.Checks.map((f) => f.name))) mismatch("checks");
  if (uint(checks.uses) !== BigInt(uses)) mismatch("uses");
  const expiration = uint(checks.expiration);
  if (expiration === null || expiration > BigInt(Math.floor(expiresAtMs / 1000))) mismatch("expiration");
  // Open to anyone, and no external condition the account never saw.
  const root = lower(checks.allowedRoot);
  if (!(root === ZERO_WORD || root === "0x" || root === "")) mismatch("allowedRoot");
  if (!Array.isArray(checks.externalChecks) || checks.externalChecks.length !== 0) mismatch("externalChecks");
  for (const field of ["effective", "contractSignatureIndex", "signerSignatureIndex"] as const) {
    if (uint(checks[field]) === null) mismatch("checks");
  }
  // The trade's own salt: one word, as the builders pad it. One intent signs one trade (intentProvider), so a confirmed
  // intent cannot sign the same terms again under another salt.
  if (typeof checks.salt !== "string" || !WORD.test(checks.salt)) mismatch("checks");
}

function checkTrade(intent: ListingIntent | BidIntent, typedData: Record<string, unknown>): void {
  checkTradeDomain(typedData.domain, intent.chainId);
  checkTradeTypes(typedData.types);
  const message = typedData.message;
  if (!hasExactly(message, ["checks", "sent", "received"])) mismatch("message");
  const { sent, received } = message;
  if (!Array.isArray(sent) || sent.length !== 1) mismatch("sent");
  if (!Array.isArray(received) || received.length !== 1) mismatch("received");
  const account = intent.account.toLowerCase();
  if (intent.kind === "listing") {
    checkChecks(message.checks, intent.uses, intent.expiresAtMs);
    if (!isAsset(sent[0], intent.asset, null)) mismatch("sent");
    const price = intent.price;
    const paid =
      price.kind === "free"
        ? isMana(received[0], intent.chainId, ASSET_TYPE.ERC20, 0n, ZERO_ADDRESS)
        : isMana(received[0], intent.chainId, price.kind === "mana" ? ASSET_TYPE.ERC20 : ASSET_TYPE.USD_PEGGED_MANA, price.wei, intent.beneficiary.toLowerCase());
    if (!paid) mismatch("received");
    return;
  }
  checkChecks(message.checks, 1, intent.expiresAtMs);
  if (!isMana(sent[0], intent.chainId, ASSET_TYPE.ERC20, intent.priceWei, null)) mismatch("sent");
  if (!isAsset(received[0], intent.asset, account)) mismatch("received");
}

function checkTransfer(intent: TransferIntent, typedData: Record<string, unknown>): void {
  const { domain, message } = typedData;
  if (!isRecord(domain) || !isRecord(message)) mismatch("message");
  // The collection's meta-transaction domain carries the chain in `salt`, as every sender here builds it.
  if (lower(domain.verifyingContract) !== intent.contract.toLowerCase() || lower(domain.salt) !== chainSalt(intent.chainId)) mismatch("contract");
  if (lower(message.from) !== intent.account.toLowerCase()) mismatch("from");
  const fields = ["functionData", "functionSignature"].filter((name) => name in message);
  if (fields.length !== 1) mismatch("call");
  const data = message[fields[0]!];
  if (typeof data !== "string" || !HEX.test(data)) mismatch("call");
  let decoded: ReturnType<typeof decodeFunctionData<typeof TRANSFERS>>;
  try {
    decoded = decodeFunctionData({ abi: TRANSFERS, data: data as Hex });
  } catch {
    mismatch("call");
  }
  // transferFrom only, as the flows send it: no data a receiver could act on, and nothing past the three words.
  if (decoded.functionName !== "transferFrom" || data.length !== 2 + 8 + 64 * 3) mismatch("call");
  const [from, to, tokenId] = decoded.args as unknown as readonly [string, string, bigint];
  if (lower(from) !== intent.account.toLowerCase() || lower(to) !== intent.to.toLowerCase() || tokenId !== intent.tokenId) mismatch("call");
}

/**
 * Throws `IntentMismatchError` unless `typedData` is exactly what `intent` confirmed. A purchase may sign several calls,
 * each settling some of its units: the units this one settles, from those not in `spent`, are returned (none for the
 * other kinds, which sign once).
 */
export function checkSigningIntent(intent: SigningIntent, typedData: unknown, spent: ReadonlySet<number> = new Set()): number[] {
  if (!isRecord(typedData)) mismatch("kind");
  const kind = boundKind(typedData);
  switch (intent.kind) {
    case "transfer":
      if (kind !== "transfer") mismatch("kind");
      checkTransfer(intent, typedData);
      return [];
    case "purchase":
      if (kind !== "purchase") mismatch("kind");
      return checkPurchase(intent, typedData, spent);
    case "name":
      if (kind !== "purchase") mismatch("kind");
      checkName(intent, typedData);
      return [];
    default:
      if (kind !== "trade") mismatch("kind");
      checkTrade(intent, typedData);
      return [];
  }
}
