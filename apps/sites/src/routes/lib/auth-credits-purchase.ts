// from: auth@e081cc6:src/components/Pages/RequestPage/creditsPurchase.ts (recognizeCreditsPurchase,
//       readMarketplacePurchase, readStorePurchase, toCredits, the peg and the asset types),
//       src/components/Pages/RequestPage/classifyRequest.ts (isDecentralandDomain, carriesOnlyTheMetaTransaction),
//       src/shared/auth/metaTransactionTypedData.ts (the MetaTransaction struct, hashed as the wallet will).
// decentraland/auth is Apache-2.0.
// A credits purchase as the Explorer asks for one: an `eth_signTypedData_v4` of the MetaTransaction the CreditsManager
// hashes, whose call is a `useCredits` spending one credit on one item. Everything returned here is read out of the bytes
// the signature covers. As upstream does, a MetaTransaction for the Credits contract that deviates from what the SDK
// builds is refused (checkCreditsMetaTransaction); so is an exact `useCredits` that isn't the one purchase recognized
// here (auth-credits-review.ts).
import { hashTypedData, toFunctionSelector, type AbiFunction } from "viem";

import { ContractName, getContract, MARKETPLACES, replacedCreditsManager } from "@/data/lib/creators/chain/contracts";

import { CREDITS_MANAGER_ABI, MARKETPLACE_ACCEPT_ABI, STORE_BUY_ABI } from "./auth-credits-abis";
import { AMOY, decodeCanonicalCall, manaContract, POLYGON, type DecodedCall } from "./auth-relay-contracts";
import { isRecord } from "./auth-request-params";
import { RefusedDecentralandCall } from "./auth-request-route";

/** One credit is a fixed 10 US cents, and a USD-pegged asset is priced in USD wei (1e18 = $1): a credit is 1e17. */
export const USD_WEI_PER_CREDIT = 10n ** 17n;
/** The ledger accounts in cents. */
export const CENTS_PER_CREDIT = 10n;

const ASSET_TYPE_ERC20 = 1n;
const ASSET_TYPE_USD_PEGGED_MANA = 2n;
const ASSET_TYPE_ERC721 = 3n;
const ASSET_TYPE_COLLECTION_ITEM = 4n;

const ZERO_ADDRESS = "0x0000000000000000000000000000000000000000";
const ZERO_BYTES32 = `0x${"0".repeat(64)}`;
const ADDRESS_RE = /^0x[0-9a-fA-F]{40}$/;
const BYTES32_RE = /^0x[0-9a-fA-F]{64}$/;
const CALLDATA_RE = /^0x([0-9a-fA-F]{2})*$/;
const MILLISECONDS_PER_SECOND = 1000;

/** The credits a USD-pegged price costs, rounded up to a whole credit, as the shop and the credits ledger size it. */
export function toCredits(priceUsdWei: bigint): bigint {
  return (priceUsdWei + USD_WEI_PER_CREDIT - 1n) / USD_WEI_PER_CREDIT;
}

export type CreditsPurchaseAsset =
  | { kind: "collection_item"; contractAddress: string; itemId: string }
  | { kind: "erc721"; contractAddress: string; tokenId: string };

/**
 * What the bytes say the item costs, in the unit they were signed in. A USD-pegged price gives its credits exactly; a
 * MANA price gives none, since they depend on the MANA/USD rate, which isn't signed.
 */
export type CreditsPurchasePrice = { kind: "usd_pegged"; usdWei: bigint; credits: bigint } | { kind: "mana"; manaWei: bigint };

export type CreditsPurchase = {
  creditsManagerAddress: string;
  via: "marketplace" | "collection_store";
  settlementAddress: string;
  asset: CreditsPurchaseAsset;
  /** Where the item goes: always the reviewing account. */
  recipient: string;
  /** Who listed it, and where its payment goes; a primary sale names neither in the bytes. */
  seller: string | null;
  paymentBeneficiary: string | null;
  paymentTokenAddress: string;
  price: CreditsPurchasePrice;
  /** The most MANA the credit may pay (a cap, in MANA wei; not credits). */
  maxCreditedValueWei: bigint;
  /** The credit's id on chain and in the credits ledger: what ties the signature to the charge. */
  creditSalt: string;
  tradeExpiresAt: bigint | null;
  creditExpiresAt: bigint;
  /** The soonest of them, unix seconds: the purchase is void once it passes. */
  expiresAt: bigint;
};

function toAddress(value: unknown): string | null {
  return typeof value === "string" && ADDRESS_RE.test(value) ? value.toLowerCase() : null;
}

function toBigInt(value: unknown): bigint | null {
  return typeof value === "bigint" ? value : null;
}

function onlyElement(value: unknown): unknown {
  return Array.isArray(value) && value.length === 1 ? value[0] : null;
}

/**
 * Timestamps are signed in seconds; one whose milliseconds a JavaScript number can't hold exactly isn't one this screen
 * reads.
 */
function isSeconds(value: bigint): boolean {
  return value < BigInt(Number.MAX_SAFE_INTEGER) / BigInt(MILLISECONDS_PER_SECOND);
}

const DOMAIN_TYPE = [
  { name: "name", type: "string" },
  { name: "version", type: "string" },
  { name: "verifyingContract", type: "address" },
  { name: "salt", type: "bytes32" },
];
const META_TRANSACTION_TYPE = [
  { name: "nonce", type: "uint256" },
  { name: "from", type: "address" },
  { name: "functionData", type: "bytes" },
];

function declares(fields: unknown, expected: ReadonlyArray<{ name: string; type: string }>): boolean {
  return (
    Array.isArray(fields) &&
    fields.length === expected.length &&
    expected.every((field, i) => isRecord(fields[i]) && fields[i].name === field.name && fields[i].type === field.type)
  );
}

function exactKeys(value: Record<string, unknown>, keys: readonly string[]): boolean {
  const own = Object.keys(value);
  return own.length === keys.length && keys.every((key) => own.includes(key));
}

/** The CreditsManager on `chainId`, lowercased, with its EIP-712 domain; null where there is none. */
export function creditsManager(chainId: number): { address: string; name: string; version: string } | null {
  try {
    const manager = getContract(ContractName.CreditsManager, chainId);
    return { address: manager.address.toLowerCase(), name: manager.name, version: manager.version };
  } catch {
    return null;
  }
}

// Read off the ABI the call is decoded against, so the two can't drift.
const USE_CREDITS_SELECTOR = toFunctionSelector(CREDITS_MANAGER_ABI[0] as AbiFunction);

/**
 * Checks a typed-data request aimed at a CreditsManager, the one Decentraland contract this page signs for: null when
 * it is aimed at none (any other typed data keeps the generic review), the `useCredits` call when it is exactly the
 * MetaTransaction the CreditsManager on `chainId` hashes, for `signer`, and that call is a purchase the Explorer sends
 * (recognizeCreditsPurchase). Anything else aimed at a CreditsManager is refused with {@link RefusedDecentralandCall}
 * rather than signed: the manager of another chain, the manager this build replaced, or another chain's salt; another
 * function; any deviation from what
 * decentraland-transactions builds (nothing but the four EIP-712 members, the two structs declared exactly, the
 * manager's own domain, the message's three fields with `from` the signer, hashed by viem the same as a payload rebuilt
 * from those fields alone, calldata that reads canonically); or a `useCredits` that isn't the single plain purchase
 * (several credits, the buyer's own MANA, a custom external call, an expired credit or listing, and the rest): the
 * Explorer sends none of those, and a custom external call is what a phishing request would use.
 */
export function checkCreditsMetaTransaction(
  param: unknown,
  signer: string,
  chainId: number,
  method = "eth_signTypedData_v4",
  nowSeconds: number = Date.now() / 1000,
): DecodedCall | null {
  let typedData: unknown = param;
  if (typeof param === "string") {
    try {
      typedData = JSON.parse(param);
    } catch {
      return null;
    }
  }
  if (!isRecord(typedData) || !isRecord(typedData.domain)) return null;
  // The Credits contract is known by its domain's address, whatever the request says it signs: anything else signed for
  // it is refused below, never left to the generic review.
  const target = toAddress(typedData.domain.verifyingContract);
  const managers = [POLYGON, AMOY]
    .flatMap((id) => [creditsManager(id)?.address, replacedCreditsManager(id)])
    .filter(Boolean);
  if (!target || !managers.includes(target)) return null;
  if (typedData.primaryType !== "MetaTransaction") {
    throw new RefusedDecentralandCall(
      "unrelayed_call",
      `The "${method}" request signs something other than a MetaTransaction for the Decentraland Credits contract, which this page doesn't sign`,
    );
  }

  const malformed = (reason: string) =>
    new RefusedDecentralandCall("malformed_signature", `The "${method}" request parameters are malformed: ${reason}`);
  if (replacedCreditsManager(chainId) === target) {
    throw new RefusedDecentralandCall(
      "unrelayed_call",
      `The "${method}" request is for a Decentraland Credits contract this site does not purchase through`,
    );
  }
  const manager = creditsManager(chainId);
  const salt = `0x${chainId.toString(16).padStart(64, "0")}`;
  const domainSalt = typeof typedData.domain.salt === "string" ? typedData.domain.salt.toLowerCase() : null;
  if (!manager || target !== manager.address || domainSalt !== salt) {
    const named = domainSalt && /^0x[0-9a-f]{64}$/.test(domainSalt) ? BigInt(domainSalt).toString() : "another chain";
    throw new RefusedDecentralandCall(
      "wrong_chain",
      `The "${method}" request is for the Decentraland Credits contract on chain ${named}, but this site's purchases are on chain ${chainId}`,
    );
  }
  if (!exactKeys(typedData, ["types", "domain", "primaryType", "message"])) {
    throw malformed("the typed data carries more than the MetaTransaction");
  }
  const { types, domain, message } = typedData;
  if (!isRecord(types) || !isRecord(message)) throw malformed("the MetaTransaction is missing its types or message");
  if (!exactKeys(types, ["EIP712Domain", "MetaTransaction"])) throw malformed("the typed data declares more than the MetaTransaction");
  if (!declares(types.EIP712Domain, DOMAIN_TYPE)) throw malformed("the domain struct is not the one the contract hashes");
  if (!declares(types.MetaTransaction, META_TRANSACTION_TYPE)) throw malformed("the MetaTransaction struct is not the one the contract hashes");
  if (!exactKeys(domain, ["name", "version", "verifyingContract", "salt"]) || domain.name !== manager.name || domain.version !== manager.version) {
    throw malformed("the domain is not the one the contract hashes");
  }
  if (!exactKeys(message, ["nonce", "from", "functionData"])) throw malformed("the message does not match its struct");
  const { nonce, from, functionData } = message;
  if (toAddress(from) !== signer.toLowerCase()) throw malformed("the MetaTransaction is for another account");
  if (typeof functionData !== "string" || !CALLDATA_RE.test(functionData)) throw malformed("the calldata is not a contract call");
  if (!(typeof nonce === "number" && Number.isSafeInteger(nonce) && nonce >= 0) && !(typeof nonce === "string" && /^(0|[1-9]\d*)$/.test(nonce))) {
    throw malformed("the nonce is not a whole number");
  }
  try {
    const canonical = {
      domain,
      primaryType: "MetaTransaction",
      types: { EIP712Domain: DOMAIN_TYPE, MetaTransaction: META_TRANSACTION_TYPE },
      message: { nonce, from, functionData },
    };
    if (hashTypedData(typedData as never) !== hashTypedData(canonical as never)) {
      throw malformed("the MetaTransaction would sign different bytes than it declares");
    }
  } catch (err) {
    if (err instanceof RefusedDecentralandCall) throw err;
    throw malformed("the MetaTransaction cannot be hashed the way the wallet would");
  }
  if (functionData.slice(0, 10).toLowerCase() !== USE_CREDITS_SELECTOR) {
    throw new RefusedDecentralandCall(
      "unrelayed_call",
      `The "${method}" request calls a function other than useCredits on the Decentraland Credits contract, which this page doesn't sign`,
    );
  }
  const call = decodeCanonicalCall(CREDITS_MANAGER_ABI, functionData);
  if (!call) throw malformed("the calldata is not a canonical useCredits call");
  const recognition = recognizeCreditsPurchase(manager.address, call, { signer, chainId, nowSeconds });
  if (recognition.status !== "recognized") {
    throw new RefusedDecentralandCall(
      "unrelayed_call",
      `The "${method}" request's useCredits call is not a purchase this page signs (${recognition.reason})`,
    );
  }
  return call;
}

export type CreditsRecognition = { status: "recognized"; purchase: CreditsPurchase } | { status: "unsupported"; reason: string };

type RecognizeContext = { signer: string; chainId: number; nowSeconds: number };

function readPurchasedAsset(asset: Record<string, unknown>): CreditsPurchaseAsset | null {
  const assetType = toBigInt(asset.assetType);
  const contractAddress = toAddress(asset.contractAddress);
  const value = toBigInt(asset.value);
  if (assetType === null || contractAddress === null || value === null || asset.extra !== "0x") return null;
  if (assetType === ASSET_TYPE_COLLECTION_ITEM) return { kind: "collection_item", contractAddress, itemId: value.toString() };
  if (assetType === ASSET_TYPE_ERC721) return { kind: "erc721", contractAddress, tokenId: value.toString() };
  return null;
}

type Read<T> = T | { reason: string };

/**
 * An `accept` of exactly one trade, open to anyone and with no external checks, sending one asset to the signer and
 * receiving one payment in the chain's MANA, USD-pegged or plain MANA.
 */
function readMarketplacePurchase(
  accept: DecodedCall,
  context: RecognizeContext,
  now: bigint,
): Read<Pick<CreditsPurchase, "asset" | "recipient" | "seller" | "paymentBeneficiary" | "paymentTokenAddress" | "price"> & { tradeExpiresAt: bigint }> {
  const trade = onlyElement(accept.args[0]);
  if (!isRecord(trade)) return { reason: "multiple_trades" };
  const seller = toAddress(trade.signer);
  const checks = trade.checks;
  if (seller === null || !isRecord(checks)) return { reason: "malformed_arguments" };
  if (checks.allowedRoot !== ZERO_BYTES32 || !Array.isArray(checks.allowedProof) || checks.allowedProof.length > 0) {
    return { reason: "gated_trade" };
  }
  if (!Array.isArray(checks.externalChecks) || checks.externalChecks.length > 0) return { reason: "external_checks" };
  const tradeExpiresAt = toBigInt(checks.expiration);
  const effective = toBigInt(checks.effective);
  const uses = toBigInt(checks.uses);
  if (tradeExpiresAt === null || effective === null || uses === null || !isSeconds(tradeExpiresAt)) {
    return { reason: "malformed_arguments" };
  }
  if (tradeExpiresAt <= now || effective > now || uses < 1n) return { reason: "expired" };

  const sent = onlyElement(trade.sent);
  const received = onlyElement(trade.received);
  if (!isRecord(sent) || !isRecord(received)) return { reason: "multiple_assets" };
  const asset = readPurchasedAsset(sent);
  if (!asset) return { reason: "asset_type" };
  const recipient = toAddress(sent.beneficiary);
  if (recipient === null || recipient !== context.signer.toLowerCase()) return { reason: "another_recipient" };

  const priceType = toBigInt(received.assetType);
  if (priceType !== ASSET_TYPE_USD_PEGGED_MANA && priceType !== ASSET_TYPE_ERC20) return { reason: "price_asset_type" };
  const paymentTokenAddress = toAddress(received.contractAddress);
  const beneficiary = toAddress(received.beneficiary);
  const amount = toBigInt(received.value);
  if (paymentTokenAddress === null || beneficiary === null || amount === null || received.extra !== "0x") {
    return { reason: "malformed_arguments" };
  }
  if (paymentTokenAddress !== manaContract(context.chainId)?.address) return { reason: "payment_token" };
  if (amount <= 0n) return { reason: "no_price" };
  // The marketplace pays a zero beneficiary to the trade's signer.
  const paymentBeneficiary = beneficiary === ZERO_ADDRESS ? seller : beneficiary;
  // The CreditsManager refuses a purchase that changes the buyer's own MANA balance.
  if (paymentBeneficiary === recipient) return { reason: "self_payment" };
  return {
    asset,
    recipient,
    seller,
    paymentBeneficiary,
    paymentTokenAddress,
    price:
      priceType === ASSET_TYPE_USD_PEGGED_MANA
        ? { kind: "usd_pegged", usdWei: amount, credits: toCredits(amount) }
        : { kind: "mana", manaWei: amount },
    tradeExpiresAt,
  };
}

/** A collection store `buy` of exactly one item of one collection, minted to the signer at a MANA price. */
function readStorePurchase(
  buy: DecodedCall,
  context: RecognizeContext,
): Read<Pick<CreditsPurchase, "asset" | "recipient" | "paymentTokenAddress" | "price">> {
  const item = onlyElement(buy.args[0]);
  if (!isRecord(item)) return { reason: "multiple_items" };
  const collection = toAddress(item.collection);
  const id = toBigInt(onlyElement(item.ids));
  const manaWei = toBigInt(onlyElement(item.prices));
  const recipient = toAddress(onlyElement(item.beneficiaries));
  if (collection === null || id === null || manaWei === null || recipient === null) return { reason: "multiple_items" };
  if (recipient !== context.signer.toLowerCase()) return { reason: "another_recipient" };
  if (manaWei <= 0n) return { reason: "no_price" };
  const mana = manaContract(context.chainId);
  if (!mana) return { reason: "payment_token" };
  return {
    asset: { kind: "collection_item", contractAddress: collection, itemId: id.toString() },
    recipient,
    paymentTokenAddress: mana.address,
    price: { kind: "mana", manaWei },
  };
}

function settlementOn(address: string, chainId: number): "marketplace" | "collection_store" | null {
  const target = address.toLowerCase();
  const at = (name: (typeof MARKETPLACES)[number] | "CollectionStore") => {
    try {
      return getContract(ContractName[name], chainId).address.toLowerCase() === target;
    } catch {
      return false;
    }
  };
  if (MARKETPLACES.some(at)) return "marketplace";
  return at("CollectionStore") ? "collection_store" : null;
}

/**
 * Reads a credits purchase out of a decoded `useCredits`, or says why it isn't one the purchase screen may stand in
 * for: no custom external-call signature, nothing from the buyer's own wallet, exactly one credit, still valid, and an
 * external call that is a marketplace `accept` or a store `buy` read canonically against that contract's ABI.
 */
export function recognizeCreditsPurchase(managerAddress: string, call: DecodedCall, context: RecognizeContext): CreditsRecognition {
  const unsupported = (reason: string): CreditsRecognition => ({ status: "unsupported", reason });
  if (call.functionName !== "useCredits") return unsupported("not_use_credits");
  try {
    const args = call.args[0];
    if (!isRecord(args)) return unsupported("malformed_arguments");
    if (args.customExternalCallSignature !== "0x") return unsupported("custom_external_call");
    if (toBigInt(args.maxUncreditedValue) !== 0n) return unsupported("own_wallet_spend");
    const maxCreditedValue = toBigInt(args.maxCreditedValue);
    if (maxCreditedValue === null) return unsupported("malformed_arguments");
    const { credits, creditsSignatures } = args;
    if (!Array.isArray(credits) || !Array.isArray(creditsSignatures) || credits.length !== 1 || creditsSignatures.length !== 1) {
      return unsupported("credit_count");
    }
    const credit = credits[0];
    if (!isRecord(credit)) return unsupported("malformed_arguments");
    const creditExpiresAt = toBigInt(credit.expiresAt);
    const creditSalt = typeof credit.salt === "string" && BYTES32_RE.test(credit.salt) ? credit.salt.toLowerCase() : null;
    if (creditExpiresAt === null || !isSeconds(creditExpiresAt) || creditSalt === null) return unsupported("malformed_arguments");
    const now = BigInt(Math.floor(context.nowSeconds));
    if (creditExpiresAt <= now) return unsupported("expired");

    const externalCall = args.externalCall;
    if (!isRecord(externalCall)) return unsupported("malformed_arguments");
    const target = toAddress(externalCall.target);
    if (target === null || typeof externalCall.selector !== "string" || typeof externalCall.data !== "string") {
      return unsupported("malformed_arguments");
    }
    const via = settlementOn(target, context.chainId);
    if (!via) return unsupported("not_a_marketplace");
    const nested = decodeCanonicalCall(
      via === "marketplace" ? MARKETPLACE_ACCEPT_ABI : STORE_BUY_ABI,
      `${externalCall.selector}${externalCall.data.slice(2)}`,
    );
    const common = {
      creditsManagerAddress: managerAddress.toLowerCase(),
      settlementAddress: target,
      maxCreditedValueWei: maxCreditedValue,
      creditSalt,
      creditExpiresAt,
    };
    if (via === "marketplace") {
      if (!nested || nested.functionName !== "accept") return unsupported("not_an_accept");
      const read = readMarketplacePurchase(nested, context, now);
      if ("reason" in read) return unsupported(read.reason);
      return {
        status: "recognized",
        purchase: {
          ...common,
          ...read,
          via,
          expiresAt: creditExpiresAt < read.tradeExpiresAt ? creditExpiresAt : read.tradeExpiresAt,
        },
      };
    }
    if (!nested || nested.functionName !== "buy") return unsupported("not_a_store_buy");
    const read = readStorePurchase(nested, context);
    if ("reason" in read) return unsupported(read.reason);
    return {
      status: "recognized",
      purchase: {
        ...common,
        ...read,
        via,
        seller: null,
        paymentBeneficiary: null,
        tradeExpiresAt: null,
        expiresAt: creditExpiresAt,
      },
    };
  } catch {
    return unsupported("malformed_arguments");
  }
}

/**
 * Every address the purchase reaches, lowercased, other than the zero address: the settlement contract, the item's
 * contract, the buyer, the payment token, and on a marketplace the seller (its signature may be a contract's, which is
 * called to check it) and the payment's beneficiary. The page vouches for the purchase only when each is Decentraland's,
 * the chain's MANA, or an account without code (see auth-credits-review.ts).
 */
export function purchaseCounterparties(purchase: CreditsPurchase): string[] {
  const all = [
    purchase.settlementAddress,
    purchase.asset.contractAddress,
    purchase.recipient,
    purchase.paymentTokenAddress,
    purchase.seller,
    purchase.paymentBeneficiary,
  ];
  return [...new Set(all.filter((a): a is string => a !== null && a !== ZERO_ADDRESS))];
}
