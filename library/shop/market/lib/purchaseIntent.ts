// What a purchase the account confirmed may sign (`signingIntent.ts` for the rest). A purchase is a meta-transaction:
// the venue's own call (a CollectionStore `buy`, an off-chain marketplace's `accept` or `acceptWithCoupon`), paid in
// MANA, or that call run by the CreditsManager's `useCredits`, paid with Credits (and, for a split, MANA from the wallet
// too). The intent lists the units the account confirmed, one per item, each with the terms its offer was reviewed at;
// a call is signed only when every item it settles is a unit not settled yet, at those terms:
//
//  - the venue: the store, or the off-chain marketplace the unit's listing is on, under that contract's own domain;
//  - the item, to the account, at the reviewed price (`settlement-terms.ts`, the rule the checkout settles by);
//  - the coupon the offer was priced with (`acceptWithCoupon`), or none (`accept`);
//  - paid as confirmed: MANA directly, or through the Shop's CreditsManager with no more MANA from the wallet than the
//    units name, and no signature of the node's but the credits' own (`customExternalCallSignature` empty).
//
// Every layer is decoded and encoded again, and must come out byte for byte the same: nothing unread rides along.
// A NAME bought with Credits is its own intent: the node signs its route (`customExternalCallSignature`), so the call
// is held to the confirmed price and MANA, one credit, and to a route for the confirmed NAME and account through the
// executor the book pairs with the manager.
//
// The checks are pure: no reads, no clock, no memory of what was signed (`intentProvider.ts` keeps that).

import { decodeAbiParameters, decodeFunctionData, encodeAbiParameters, encodeFunctionData, getAbiItem, keccak256, toFunctionSelector, type Hex } from "viem";

import { parseNameLabel } from "../../model/asset";
import type { ChainId } from "../../model/chain";
import type { Quote } from "../../model/settlement";
import { COLLECTION_STORE_ABI, CREDITS_MANAGER_ABI, MARKETPLACE_ABI } from "../../checkout/chain/abi";
import { createShopContracts, type ContractInfo, type MetaTxStyle } from "../../checkout/chain/contracts";
import { listingPriceMatches, manaPriceQuote, RATE_DISCOUNT, storePriceMatches } from "../../checkout/lib/settlement-terms";
import {
  ADDRESS,
  ASSET_TYPE,
  chainSalt,
  DOMAIN_FIELDS,
  DOMAIN_TYPES,
  emptyBytes,
  hasExactly,
  HEX,
  IntentMismatchError,
  isRecord,
  lower,
  mismatch,
  sameFields,
  uint,
  WORD,
  type IntentAsset,
} from "./intentParts";

/** One item the account confirmed buying, at the terms its offer was reviewed at. A line of quantity 3 is three. */
export type PurchaseUnit = {
  /** Where it settles: the CollectionStore (a mint) or an off-chain marketplace (a listing). */
  venue: "store" | "market";
  /** That contract, lowercase. */
  contract: string;
  /** What it buys: a collection item (a mint, a primary listing) or a minted token (a resale). */
  asset: IntentAsset;
  /**
   * How it is paid: `mana`, the venue's call alone, from the wallet; `credits`, through the CreditsManager, nothing from
   * the wallet; `split`, through the CreditsManager, `manaFromWallet` of it from the wallet.
   */
  method: "credits" | "mana" | "split";
  /** Its price as reviewed: a Credits quote when paid with Credits alone, its MANA quote otherwise. */
  quote: Quote;
  /**
   * The offer's Credits quote, which holds a listing priced in USD and paid in MANA to its reviewed price. With none, the
   * MANA quote's own USD price (`usdCents`) does; with neither, such a listing is refused.
   */
  usdQuote: Quote | null;
  /**
   * The offer's MANA quote, which holds what Credits alone pay for a price set in MANA (a mint's, or a listing's): their
   * Credits quote is in USD and says nothing of it. With none, such a unit is refused.
   */
  manaQuote: Quote | null;
  /** The coupon the offer was priced with: settled with exactly it (`acceptWithCoupon`), or with none (`accept`). */
  coupon: { couponAddress: string; discountPpm: number } | null;
  /** Several items in one listing: `asset` is one of them, and the rest go to the account too. */
  bundle: boolean;
  /** MANA its wallet pays through the CreditsManager, in wei: a split's gap; 0 otherwise. */
  manaFromWallet: bigint;
};

export type PurchaseIntent = {
  kind: "purchase";
  /** The account that buys, and receives what it buys. */
  account: string;
  chainId: ChainId;
  /** The CreditsManager the Shop spends credits through on this chain (its current one), lowercase; null for none. */
  manager: string | null;
  units: readonly PurchaseUnit[];
};

export type NameIntent = {
  kind: "name";
  account: string;
  chainId: ChainId;
  /** The CreditsManager the NAME's credit is spent through (the Shop's current one), lowercase. */
  manager: string;
  /** The NAME's price as confirmed, in MANA wei: what the call may credit. */
  priceWei: bigint;
  /** The MANA the confirmed payment takes from the wallet, in wei: 0 with Credits alone. */
  manaWei: bigint;
  /** The NAME as confirmed and as the route is asked for, exactly as typed: the route's salt binds it. */
  name: string;
};

const USE_CREDITS = getAbiItem({ abi: CREDITS_MANAGER_ABI, name: "useCredits" });
const STORE_BUY = getAbiItem({ abi: COLLECTION_STORE_ABI, name: "buy" });
const ACCEPT = getAbiItem({ abi: MARKETPLACE_ABI, name: "accept" });
const ACCEPT_WITH_COUPON = getAbiItem({ abi: MARKETPLACE_ABI, name: "acceptWithCoupon" });

export const USE_CREDITS_SELECTOR = toFunctionSelector(USE_CREDITS);
const STORE_BUY_SELECTOR = toFunctionSelector(STORE_BUY);
const ACCEPT_SELECTOR = toFunctionSelector(ACCEPT);
const ACCEPT_WITH_COUPON_SELECTOR = toFunctionSelector(ACCEPT_WITH_COUPON);

/** The calls that buy: each is signed only against a purchase (or a NAME) the account confirmed, wherever it is sent. */
export const PURCHASE_SELECTORS: ReadonlySet<string> = new Set([USE_CREDITS_SELECTOR, STORE_BUY_SELECTOR, ACCEPT_SELECTOR, ACCEPT_WITH_COUPON_SELECTOR]);

/**
 * The external calls the CreditsManager runs without reading `customExternalCallSignature`. It routes on the target
 * first (`_handlePreExecution`): the CollectionStore takes `buy`, an allowed marketplace `accept` or `acceptWithCoupon`,
 * and the legacy marketplace `executeOrder`, each settled by checks of its own. Only every other target takes the custom
 * path, where the node's signature over the sender, the chain, the manager and the whole external call is checked. So a
 * route the node signed is never one of these (`safeExecuteOrder` is refused alongside, as no route uses it).
 */
const VENUE_SELECTORS: ReadonlySet<string> = new Set([
  STORE_BUY_SELECTOR,
  ACCEPT_SELECTOR,
  ACCEPT_WITH_COUPON_SELECTOR,
  toFunctionSelector("function executeOrder(address nftAddress, uint256 assetId, uint256 price)"),
  toFunctionSelector("function safeExecuteOrder(address nftAddress, uint256 assetId, uint256 price, bytes fingerprint)"),
]);

// The CollectionManager's `createCollection`, and the CollectionManager on each chain the creators publish on
// (Sites' contract registry; its test holds these to it).
const CREATE_COLLECTION_SELECTOR = "0x35a629c2";
const COLLECTION_MANAGERS: Partial<Record<number, string>> = {
  137: "0x9d32aac179153a991e832550d9f96441ea27763a",
  80002: "0x5309ae874fc4eb21adcd63f8b6c3f766cc3b1849",
};

// The contracts as the Shop's book lists them: the CreditsManager's address is the intent's (the Shop's current one).
const BOOK = createShopContracts(() => null);

/** The NAME executor's `execute((address,bytes,bytes))`: the custom external call a NAME route runs. */
export const NAME_ROUTE_SELECTOR = toFunctionSelector("execute((address,bytes,bytes))");
const NAME_ROUTE_BINDING = [{ type: "string" }, { type: "string" }, { type: "address" }] as const;

/**
 * The first 16 bytes of `keccak256(abi.encode("dcl-one:name-route:v1", name, beneficiary))`, as `0x` and 32 hex digits:
 * the half of a NAME route's signed salt that names what the route registers and for whom (the node's
 * `name_route::route::binding`).
 */
export function nameRouteBinding(name: string, beneficiary: string): Hex {
  return keccak256(encodeAbiParameters(NAME_ROUTE_BINDING, ["dcl-one:name-route:v1", name, beneficiary.toLowerCase() as Hex])).slice(0, 34) as Hex;
}

// The coupon's terms (CollectionDiscountCoupon) and the proofs its caller passes.
const COUPON_DATA = [{ type: "uint256" }, { type: "uint256" }, { type: "bytes32" }] as const;
const COUPON_CALLER_DATA = [{ type: "tuple", components: [{ name: "proofs", type: "bytes32[][]" }] }] as const;
const PPM = 1_000_000;

type UseCreditsCall = {
  credits: readonly { value: bigint; expiresAt: bigint; salt: Hex }[];
  creditsSignatures: readonly Hex[];
  externalCall: { target: Hex; selector: Hex; data: Hex; expiresAt: bigint; salt: Hex };
  customExternalCallSignature: Hex;
  maxUncreditedValue: bigint;
  maxCreditedValue: bigint;
};

type OnChainAsset = { assetType: bigint; contractAddress: Hex; value: bigint; beneficiary: Hex; extra: Hex };
type OnChainTrade = { sent: readonly OnChainAsset[]; received: readonly OnChainAsset[] };

/** What a venue's call settles, item by item. */
type Settled =
  | { venue: "store"; contract: string; collection: string; itemId: bigint; price: bigint; beneficiary: string }
  | { venue: "market"; contract: string; trade: OnChainTrade; coupon: { couponAddress: string; discountType: bigint; discount: bigint } | null };

function metaTxType(style: MetaTxStyle) {
  return [
    { name: "nonce", type: "uint256" },
    { name: "from", type: "address" },
    { name: style, type: "bytes" },
  ] as const;
}

/**
 * The call a meta-transaction signs, when it is one for `account` to one of `targets`, under that contract's own domain
 * and type, with nothing else in its message.
 */
function readMetaTx(typed: Record<string, unknown>, targets: readonly ContractInfo[], chainId: ChainId, account: string): { target: ContractInfo; data: Hex } {
  if (typed.primaryType !== "MetaTransaction") mismatch("kind");
  const { domain, types, message } = typed;
  if (!hasExactly(domain, DOMAIN_FIELDS)) mismatch("domain");
  const target = targets.find((t) => t.address === lower(domain.verifyingContract));
  if (!target?.metaTx || domain.name !== target.name || domain.version !== target.version || lower(domain.salt) !== chainSalt(chainId)) mismatch("domain");
  if (!isRecord(types)) mismatch("types");
  // Wallets derive the domain's type from the domain when it is left out; written, it must be the domain's.
  if ("EIP712Domain" in types && !sameFields(types.EIP712Domain, DOMAIN_TYPES)) mismatch("types");
  if (Object.keys(types).filter((name) => name !== "EIP712Domain").length !== 1 || !sameFields(types.MetaTransaction, metaTxType(target.metaTx))) mismatch("types");
  if (!hasExactly(message, ["nonce", "from", target.metaTx]) || uint(message.nonce) === null) mismatch("message");
  if (lower(message.from) !== account.toLowerCase()) mismatch("from");
  const data = message[target.metaTx];
  if (typeof data !== "string" || !HEX.test(data) || data.length < 10) mismatch("call");
  return { target, data: data.toLowerCase() as Hex };
}

/** `useCredits`, decoded, when `data` is exactly its canonical encoding. */
function readUseCredits(data: Hex): UseCreditsCall {
  try {
    const decoded = decodeFunctionData({ abi: CREDITS_MANAGER_ABI, data });
    if (decoded.functionName !== "useCredits") mismatch("call");
    if (encodeFunctionData({ abi: CREDITS_MANAGER_ABI, functionName: "useCredits", args: decoded.args }).toLowerCase() !== data) mismatch("call");
    return decoded.args[0] as unknown as UseCreditsCall;
  } catch {
    return mismatch("call");
  }
}

/** A coupon's terms, when its data and its caller's data are exactly their canonical encodings. */
function readCoupon(coupon: { couponAddress: Hex; data: Hex; callerData: Hex }): { couponAddress: string; discountType: bigint; discount: bigint } {
  const [discountType, discount, root] = decodeAbiParameters(COUPON_DATA, coupon.data);
  if (encodeAbiParameters(COUPON_DATA, [discountType, discount, root]).toLowerCase() !== coupon.data.toLowerCase()) mismatch("call");
  const [caller] = decodeAbiParameters(COUPON_CALLER_DATA, coupon.callerData);
  if (encodeAbiParameters(COUPON_CALLER_DATA, [caller]).toLowerCase() !== coupon.callerData.toLowerCase()) mismatch("call");
  return { couponAddress: coupon.couponAddress.toLowerCase(), discountType, discount };
}

/**
 * What a venue's call settles, when it is exactly its canonical encoding and the call the venue makes: the store's `buy`,
 * a marketplace's `accept` or `acceptWithCoupon` (one coupon per trade).
 */
function readVenueCall(venue: "store" | "market", contract: string, data: Hex): Settled[] {
  try {
    if (venue === "store") {
      const decoded = decodeFunctionData({ abi: COLLECTION_STORE_ABI, data });
      if (decoded.functionName !== "buy") mismatch("call");
      if (encodeFunctionData({ abi: COLLECTION_STORE_ABI, functionName: "buy", args: decoded.args }).toLowerCase() !== data) mismatch("call");
      return decoded.args[0].flatMap((entry) => {
        const { ids, prices, beneficiaries } = entry;
        if (ids.length !== prices.length || ids.length !== beneficiaries.length) mismatch("call");
        return ids.map((itemId, i) => ({
          venue: "store" as const,
          contract,
          collection: entry.collection.toLowerCase(),
          itemId,
          price: prices[i]!,
          beneficiary: beneficiaries[i]!.toLowerCase(),
        }));
      });
    }
    const decoded = decodeFunctionData({ abi: MARKETPLACE_ABI, data });
    if (decoded.functionName !== "accept" && decoded.functionName !== "acceptWithCoupon") mismatch("call");
    if (encodeFunctionData({ abi: MARKETPLACE_ABI, functionName: decoded.functionName, args: decoded.args } as Parameters<typeof encodeFunctionData>[0]).toLowerCase() !== data) {
      mismatch("call");
    }
    const [trades, coupons] = decoded.args as unknown as [readonly OnChainTrade[], readonly { couponAddress: Hex; data: Hex; callerData: Hex }[] | undefined];
    if (coupons && coupons.length !== trades.length) mismatch("call");
    return trades.map((trade, i) => ({ venue: "market" as const, contract, trade, coupon: coupons ? readCoupon(coupons[i]!) : null }));
  } catch (e) {
    if (e instanceof IntentMismatchError) throw e;
    return mismatch("call");
  }
}

function sameAsset(asset: OnChainAsset, unit: IntentAsset): boolean {
  if (lower(asset.contractAddress) !== unit.contract.toLowerCase()) return false;
  return unit.kind === "token"
    ? asset.assetType === ASSET_TYPE.ERC721 && asset.value === unit.tokenId
    : asset.assetType === ASSET_TYPE.COLLECTION_ITEM && asset.value === unit.itemId;
}

/** Whether `item` is `unit`, settled at its terms and to `account`, paid the way the call pays (`credited`). */
function fits(item: Settled, unit: PurchaseUnit, credited: boolean, chainId: ChainId, account: string): boolean {
  if (credited ? unit.method === "mana" : unit.method !== "mana") return false;
  // What a price set in MANA is held to (settlement's rule): the MANA quote, the offer's when Credits alone pay. The
  // signer can't tell which trade or store price it holds, so with none it signs nothing.
  const manaHeld = manaPriceQuote(unit.quote, unit.manaQuote) !== null;
  if (item.venue !== unit.venue || item.contract !== unit.contract.toLowerCase()) return false;
  if (item.venue === "store") {
    return (
      unit.asset.kind === "item" &&
      item.collection === unit.asset.contract.toLowerCase() &&
      item.itemId === unit.asset.itemId &&
      item.beneficiary === account &&
      manaHeld &&
      storePriceMatches(item.price, unit.quote, unit.manaQuote)
    );
  }
  const { trade, coupon } = item;
  // The coupon the offer was priced with, for its very discount, or none. `couponAddress` is the coupon contract (the
  // offer's), not the coupon manager: the marketplace's own manager verifies the coupon and runs only the contracts it
  // allows, and the marketplace is the unit's.
  if (!coupon !== !unit.coupon) return false;
  if (coupon && unit.coupon) {
    if (coupon.couponAddress !== unit.coupon.couponAddress.toLowerCase()) return false;
    if (coupon.discountType !== BigInt(RATE_DISCOUNT) || coupon.discount !== BigInt(unit.coupon.discountPpm)) return false;
  }
  // Every item the listing sends goes to the account; one of them is the unit's (only one, unless a bundle).
  if (trade.sent.length === 0 || (!unit.bundle && trade.sent.length !== 1)) return false;
  const nfts = trade.sent.every((a) => (a.assetType === ASSET_TYPE.ERC721 || a.assetType === ASSET_TYPE.COLLECTION_ITEM) && lower(a.beneficiary) === account);
  if (!nfts || !trade.sent.some((a) => sameAsset(a, unit.asset))) return false;
  // What it costs: MANA, or MANA priced in USD, once, at the reviewed price.
  if (trade.received.length !== 1) return false;
  const [price] = trade.received as [OnChainAsset];
  const mana = BOOK.chainContracts(chainId)?.mana.address;
  if ((price.assetType !== ASSET_TYPE.ERC20 && price.assetType !== ASSET_TYPE.USD_PEGGED_MANA) || lower(price.contractAddress) !== mana || !emptyBytes(price.extra)) return false;
  // Settlement's own rule: a MANA price holds against the MANA quote, a USD price against the USD price the buyer
  // reviewed. The check can't tell which trade a line named, so with no price to hold it to, it refuses (`named: false`).
  if (price.assetType === ASSET_TYPE.ERC20 && !manaHeld) return false;
  const listing = { assetType: Number(price.assetType), amount: price.value.toString() };
  return listingPriceMatches(listing, unit.coupon?.discountPpm, unit.quote, unit.usdQuote, unit.manaQuote, false);
}

/**
 * Pairs every item with a unit of `open` it fits, each unit at most once (Kuhn's augmenting paths): the units, item by
 * item, or null when some item fits none left.
 */
function assignUnits(items: number, open: readonly number[], fit: (item: number, unit: number) => boolean): number[] | null {
  const fitting = Array.from({ length: items }, (_, item) => open.filter((unit) => fit(item, unit)));
  const holder = new Map<number, number>();
  const place = (item: number, seen: Set<number>): boolean => {
    // A free unit first; else one whose item can move to another.
    const free = fitting[item]!.find((unit) => !seen.has(unit) && !holder.has(unit));
    if (free !== undefined) {
      holder.set(free, item);
      return true;
    }
    for (const unit of fitting[item]!) {
      if (seen.has(unit)) continue;
      seen.add(unit);
      if (place(holder.get(unit)!, seen)) {
        holder.set(unit, item);
        return true;
      }
    }
    return false;
  };
  for (let item = 0; item < items; item++) if (!place(item, new Set())) return null;
  const units: number[] = [];
  for (const [unit, item] of holder) units[item] = unit;
  return units;
}

const isAddress = (value: unknown): boolean => typeof value === "string" && ADDRESS.test(value);
const isId = (value: unknown): boolean => typeof value === "bigint" && value >= 0n;

/** A unit a call can be held to: its venue, item, method, quotes and coupon each well formed and consistent. */
function wellFormedUnit(unit: PurchaseUnit): boolean {
  if (!isRecord(unit) || (unit.venue !== "store" && unit.venue !== "market") || !isAddress(unit.contract)) return false;
  const { asset, quote, usdQuote, manaQuote, coupon } = unit;
  if (!isRecord(asset) || !isAddress(asset.contract)) return false;
  if (asset.kind === "token" ? !isId(asset.tokenId) : asset.kind !== "item" || !isId(asset.itemId)) return false;
  // The store mints items, and with no coupon.
  if (unit.venue === "store" && (asset.kind !== "item" || coupon !== null)) return false;
  if (!isRecord(quote) || (unit.method === "credits" ? quote.method !== "credits" : quote.method !== "mana")) return false;
  if (quote.method === "mana" && quote.usdCents !== undefined && (!Number.isSafeInteger(quote.usdCents) || quote.usdCents <= 0)) return false;
  if (unit.method !== "credits" && unit.method !== "mana" && unit.method !== "split") return false;
  if (usdQuote !== null && (!isRecord(usdQuote) || usdQuote.method !== "credits")) return false;
  if (manaQuote !== null && (!isRecord(manaQuote) || manaQuote.method !== "mana" || typeof manaQuote.amount !== "bigint" || manaQuote.amount <= 0n)) return false;
  if (coupon !== null) {
    if (!isRecord(coupon) || !isAddress(coupon.couponAddress)) return false;
    if (!Number.isSafeInteger(coupon.discountPpm) || coupon.discountPpm <= 0 || coupon.discountPpm >= PPM) return false;
  }
  if (typeof unit.bundle !== "boolean" || typeof unit.manaFromWallet !== "bigint") return false;
  // From the wallet through the CreditsManager: a split's gap, and nothing for a unit paid with Credits alone.
  return unit.method === "split" ? unit.manaFromWallet > 0n : unit.manaFromWallet === 0n;
}

function checkPurchaseIntent(intent: PurchaseIntent): void {
  if (!isAddress(intent.account) || (intent.manager !== null && !isAddress(intent.manager))) mismatch("intent");
  if (!Array.isArray(intent.units) || intent.units.length === 0 || !intent.units.every(wellFormedUnit)) mismatch("intent");
}

/** The CreditsManager the intent names, under the Shop's own domain for it on that chain. */
function managerTarget(chainId: ChainId, manager: string | null): ContractInfo | null {
  const book = BOOK.chainContracts(chainId)?.creditsManager ?? null;
  return book && manager ? { ...book, address: manager.toLowerCase() as ContractInfo["address"] } : null;
}

/**
 * The units of `intent` the purchase call in `typed` settles, from those not in `spent`; throws `IntentMismatchError`
 * unless it settles only such units, each at its confirmed terms.
 */
export function checkPurchase(intent: PurchaseIntent, typed: Record<string, unknown>, spent: ReadonlySet<number>): number[] {
  checkPurchaseIntent(intent);
  const { chainId } = intent;
  const account = intent.account.toLowerCase();
  const book = BOOK.chainContracts(chainId);
  const manager = managerTarget(chainId, intent.manager);
  const venues = [book?.collectionStore ?? null, ...(book?.offChainMarketplaces ?? [])].filter((c): c is ContractInfo => c !== null);
  const venueOf = (address: string): "store" | "market" | null =>
    address === book?.collectionStore?.address ? "store" : book?.offChainMarketplaces.some((m) => m.address === address) ? "market" : null;
  const { target, data } = readMetaTx(typed, manager ? [manager, ...venues] : venues, chainId, account);

  let items: Settled[];
  let credited = false;
  let fromWallet = 0n;
  if (target === manager) {
    const args = readUseCredits(data);
    // A purchase spends the credits the node signed and nothing it signs besides: its call goes to a venue the manager
    // allows on its own.
    if (!emptyBytes(lower(args.customExternalCallSignature))) mismatch("credits");
    const call = args.externalCall;
    const venue = venueOf(lower(call.target));
    if (!venue) mismatch("call");
    const selector = call.selector.toLowerCase();
    // Store with `buy`, marketplace with `accept` or `acceptWithCoupon`; nothing else, either way round.
    if (venue === "store" ? selector !== STORE_BUY_SELECTOR : selector !== ACCEPT_SELECTOR && selector !== ACCEPT_WITH_COUPON_SELECTOR) mismatch("call");
    items = readVenueCall(venue, lower(call.target), `${selector}${call.data.slice(2)}`.toLowerCase() as Hex);
    credited = true;
    fromWallet = args.maxUncreditedValue;
  } else {
    const venue = venueOf(target.address);
    if (!venue) mismatch("domain");
    items = readVenueCall(venue, target.address, data);
  }

  // A call that buys nothing is no purchase anyone confirmed.
  if (items.length === 0) mismatch("call");
  const units = intent.units;
  const open = units.map((_, i) => i).filter((i) => !spent.has(i));
  const assigned = assignUnits(items.length, open, (item, unit) => fits(items[item]!, units[unit]!, credited, chainId, account));
  if (!assigned) mismatch("units");
  // No more MANA from the wallet than the units it settles name (none for Credits alone).
  if (credited && fromWallet > assigned.reduce((sum, i) => sum + units[i]!.manaFromWallet, 0n)) mismatch("credits");
  return assigned;
}

/** Throws `IntentMismatchError` unless `typed` is the NAME's `useCredits` as confirmed. */
export function checkName(intent: NameIntent, typed: Record<string, unknown>): void {
  if (!isAddress(intent.account) || !isAddress(intent.manager) || parseNameLabel(intent.name) === null) mismatch("intent");
  if (typeof intent.priceWei !== "bigint" || intent.priceWei <= 0n || typeof intent.manaWei !== "bigint" || intent.manaWei < 0n || intent.manaWei > intent.priceWei) {
    mismatch("intent");
  }
  const manager = managerTarget(intent.chainId, intent.manager);
  if (!manager) mismatch("domain");
  const { data } = readMetaTx(typed, [manager], intent.chainId, intent.account.toLowerCase());
  const args = readUseCredits(data);
  // One credit, the confirmed price credited, no more MANA from the wallet than shown, and the route the node signed.
  if (args.credits.length !== 1 || args.creditsSignatures.length !== 1) mismatch("credits");
  if (args.maxCreditedValue !== intent.priceWei || args.maxUncreditedValue > intent.manaWei) mismatch("credits");
  if (emptyBytes(lower(args.customExternalCallSignature))) mismatch("credits");
  // The route is a call the manager checks the node's signature for: the custom path, never a venue call.
  const call = args.externalCall;
  if (VENUE_SELECTORS.has(lower(call.selector))) mismatch("call");
  // The executor's `execute`, on the executor the book pairs with this manager; none paired, nothing signs.
  const route = BOOK.chainContracts(intent.chainId)?.nameRoute ?? null;
  if (!route || route.creditsManager !== manager.address) mismatch("call");
  if (lower(call.target) !== route.executor || lower(call.selector) !== NAME_ROUTE_SELECTOR) mismatch("call");
  // The node signs a route only once its bridge message registers this NAME for this account, and puts that pair's binding
  // in the salt it signs; the manager runs the call only under that signature. So the binding is read here, never the
  // bridge's own encoding.
  if (lower(call.salt).slice(0, 34) !== nameRouteBinding(intent.name, intent.account)) mismatch("call");
}

/**
 * A creator's publication paid with a credit (`publishCollection.ts`), which signs without an intent until the creators'
 * pages confirm one: a CreditsManager meta-transaction whose one credit runs `createCollection` on the chain's
 * CollectionManager, with the node's signature for that call and nothing from the wallet. Which CreditsManager is left
 * to the wallet's own check (`managed-typed-data.ts` signs only for the Shop's contracts).
 */
export function isCreditedPublication(typed: Record<string, unknown>): boolean {
  if (typed.primaryType !== "MetaTransaction" || !isRecord(typed.domain) || !isRecord(typed.message)) return false;
  const salt = lower(typed.domain.salt);
  if (!WORD.test(salt)) return false;
  const chainId = Number(BigInt(salt)) as ChainId;
  const manager = BOOK.chainContracts(chainId)?.creditsManager ?? null;
  const collectionManager = COLLECTION_MANAGERS[chainId];
  if (!manager || !collectionManager || typed.domain.name !== manager.name || typed.domain.version !== manager.version) return false;
  const data = typed.message.functionData;
  if (typeof data !== "string" || !HEX.test(data) || "functionSignature" in typed.message) return false;
  let args: UseCreditsCall;
  try {
    args = readUseCredits(data.toLowerCase() as Hex);
  } catch {
    return false;
  }
  return (
    lower(args.externalCall.target) === collectionManager &&
    lower(args.externalCall.selector) === CREATE_COLLECTION_SELECTOR &&
    !emptyBytes(lower(args.customExternalCallSignature)) &&
    args.maxUncreditedValue === 0n &&
    args.credits.length === 1 &&
    args.creditsSignatures.length === 1
  );
}

export const PUBLICATION = { collectionManagers: COLLECTION_MANAGERS, createCollectionSelector: CREATE_COLLECTION_SELECTOR } as const;
