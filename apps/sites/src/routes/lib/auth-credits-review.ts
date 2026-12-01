// from: auth@e081cc6:src/components/Pages/RequestPage/RequestPage.tsx (reviewMetaTransaction, verifyCounterparties),
//       utils.ts (fetchCollectionItemMetadata, fetchPurchasedAssetMetadata), types.ts (CreditsPurchaseData).
// decentraland/auth is Apache-2.0.
// The "Confirm your purchase" screen for a credits purchase, built before anything is shown, or null to keep the generic
// review. The bytes say what is bought and for how much (auth-credits-purchase.ts); what they can't say is checked here:
// that everything the call reaches is Decentraland's, the chain's MANA or an account without code; that the item's
// contract is a collection Decentraland deployed; and what the purchase actually debits (auth-credits-pricing.ts). The
// item's name and picture are fetched last and can't decide anything.
import type { AuthIdentity } from "@/data/lib/auth/types";
import { formatUntrustedLabel } from "@/data/lib/auth/untrusted-label";
import { itemUrn } from "@shop/detail/lib/urn";

import {
  CENTS_PER_CREDIT,
  checkCreditsMetaTransaction,
  creditsManager,
  purchaseCounterparties,
  recognizeCreditsPurchase,
  type CreditsPurchase,
  type CreditsPurchaseAsset,
} from "./auth-credits-purchase";
import {
  approximateChargeBounds,
  verifyCharge,
  type AuthorizedChargeResult,
  type ChargeVerdict,
  type ManaUsdRate,
} from "./auth-credits-pricing";
import { AMOY, manaContract, POLYGON } from "./auth-relay-contracts";
import { RPC_INVALID_PARAMS, type RequestRejection } from "./auth-request-params";
import { RefusedDecentralandCall } from "./auth-request-route";
import { RARITIES, readCapped } from "./auth-transfer";

/** The credits the screen states: always the ledger's charge, checked against the signed price. */
export type CreditsPricing =
  | { kind: "exact"; credits: bigint }
  | { kind: "converted"; credits: bigint; manaWei: bigint; rate: ManaUsdRate };

export type PurchasedItem = { name: string; imageUrl: string; rarity: string };

export type CreditsReview = {
  purchase: CreditsPurchase;
  pricing: CreditsPricing;
  /** Cosmetic: null when the item couldn't be named, and the screen names it by its identifiers. */
  item: PurchasedItem | null;
  chainId: number;
  /**
   * Addresses the call reaches that had no code when checked, other than the buyer's: code could be deployed there
   * before the call executes, so approving asks for that to be acknowledged.
   */
  callbackAddresses: string[];
};

/**
 * What a credits purchase request turned out to be:
 * - `screen`: vouched for whole, shown as the purchase screen;
 * - `generic`: something needed to vouch for it couldn't be had (no session of the buyer's to ask the ledger with, a
 *   ledger or a feed that didn't answer, a counterparty or collection that can't be confirmed), so the payload is shown
 *   whole, and the purchase's own deadline (the credit's or the listing's) still bounds the approval. Its `chainId` is
 *   the chain it was validated for, as the screen's is: the typed data names it only in its domain's salt, so it is what
 *   a phone wallet is paired and asked on;
 * - `refused`: the ledger confirmed the credit debits something other than this purchase (another amount, other lines,
 *   no longer pending, or no such credit for this account). The payload can't show an off-chain debit, so no review of
 *   it can make that safe to sign. That answer wins over anything else missing: it needs nothing more to be conclusive.
 *   A request for the Credits contract that is no longer a purchase this page signs (its credit or listing expired since
 *   it was loaded, say) is refused too, never handed back as a generic review without its deadline.
 */
export type CreditsOutcome =
  | { kind: "screen"; review: CreditsReview }
  | { kind: "generic"; expiresAt: bigint; chainId: number }
  | { kind: "refused"; rejection: RequestRejection };

// The ledger's verdict where the price can't be bounded (no MANA/USD rate): what it says about the credit itself (none,
// not pending, several lines, not a whole number of credits) is conclusive; a well-formed charge can't be checked.
function chargeVerdict(result: AuthorizedChargeResult, bounds: { minCents: bigint; maxCents: bigint } | null): ChargeVerdict {
  if (bounds) return verifyCharge(result, bounds.minCents, bounds.maxCents);
  const verdict = verifyCharge(result, 0n, BigInt(Number.MAX_SAFE_INTEGER) * CENTS_PER_CREDIT);
  return verdict === "verified" ? "unavailable" : verdict;
}

/** A lookup's answer, or `fallback` when it failed: one lookup failing never hides another's answer. */
function settled<T, F>(lookup: () => Promise<T>, fallback: F): Promise<T | F> {
  return Promise.resolve()
    .then(lookup)
    .catch(() => fallback);
}

const CONFIRMED_MISMATCH: Readonly<Record<Exclude<ChargeVerdict, "verified" | "unavailable">, string>> = {
  mismatch: "the credits ledger debits another amount for this credit than this item's price",
  grouped: "the credit pays for more than this item",
  not_pending: "the credit is no longer pending",
  not_found: "the credits ledger holds no such credit for this account",
};

export type CreditsReviewDeps = {
  /** The buyer's own session on this site: the ledger answers only them. Null means the charge can't be read. */
  identity: AuthIdentity | null;
  isCollection: (address: string, chainId: number) => Promise<boolean>;
  isWithoutCode: (address: string, chainId: number) => Promise<boolean>;
  charge: (salt: string, identity: AuthIdentity) => Promise<AuthorizedChargeResult>;
  rate: (chainId: number) => Promise<ManaUsdRate>;
  item: (asset: CreditsPurchaseAsset, chainId: number) => Promise<PurchasedItem>;
  now?: () => number;
};

type Counterparties = {
  /** The ones without code, other than the buyer's; null when any is code the request chose, or couldn't be checked. */
  callbackAddresses: string[] | null;
  /** Whether each address with code was a collection Decentraland deployed (false when that couldn't be checked). */
  collections: ReadonlyMap<string, boolean>;
};

/**
 * Whether every address the purchase reaches is one the screen can stand behind; the ones without code, other than the
 * buyer's, are returned so approval can ask about them. The collection check each address with code needed is kept, so
 * the item's contract isn't asked about twice.
 */
async function checkCounterparties(
  purchase: CreditsPurchase,
  signer: string,
  chainId: number,
  deps: CreditsReviewDeps,
): Promise<Counterparties> {
  const recognized = new Set([purchase.settlementAddress, manaContract(chainId)?.address ?? ""]);
  const empty: string[] = [];
  const collections = new Map<string, boolean>();
  const verdicts = await Promise.all(
    purchaseCounterparties(purchase).map(async (address) => {
      try {
        if (recognized.has(address)) return true;
        if (await deps.isWithoutCode(address, chainId)) {
          if (address !== signer) empty.push(address);
          return true;
        }
        // The enclosing catch would make this address's verdict false on its own; this one also records the failed
        // check as `false`, so the item's contract reads it from the map rather than being asked again.
        const collection = await deps.isCollection(address, chainId).catch(() => false);
        collections.set(address, collection);
        return collection;
      } catch {
        return false;
      }
    }),
  );
  return { callbackAddresses: verdicts.every(Boolean) ? empty.sort() : null, collections };
}

export async function creditsReview(
  method: string,
  params: unknown[],
  sender: string | null,
  chainId: number,
  deps: CreditsReviewDeps,
): Promise<CreditsOutcome | null> {
  if (method !== "eth_signTypedData_v4" && method !== "eth_signTypedData_v3") return null;
  const signer = typeof params[0] === "string" ? params[0].toLowerCase() : null;
  if (!signer || (sender !== null && signer !== sender.toLowerCase())) return null;
  // One clock reading for the whole check: the purchase recognized below is the one checked here, at the same instant.
  const nowSeconds = (deps.now ?? Date.now)() / 1000;
  let call: ReturnType<typeof checkCreditsMetaTransaction>;
  try {
    call = checkCreditsMetaTransaction(params[1], signer, chainId, method, nowSeconds);
  } catch (err) {
    // Aimed at the Credits contract but not a purchase this page signs, now: refused, as it would be on loading.
    if (err instanceof RefusedDecentralandCall) return { kind: "refused", rejection: err.rejection };
    return null;
  }
  const manager = creditsManager(chainId);
  if (!manager || !call) return null;
  const recognition = recognizeCreditsPurchase(manager.address, call, { signer, chainId, nowSeconds });
  if (recognition.status !== "recognized") {
    return {
      kind: "refused",
      rejection: new RefusedDecentralandCall(
        "unrelayed_call",
        `The "${method}" request's useCredits call is not a purchase this page signs (${recognition.reason})`,
      ).rejection,
    };
  }
  const { purchase } = recognition;
  const generic: CreditsOutcome = { kind: "generic", expiresAt: purchase.expiresAt, chainId };

  // Every lookup is made, and the ledger's answer is read whatever else couldn't be had: a credit the ledger shows debits
  // something else refuses the purchase even where the screen couldn't vouch for its counterparties or its price.
  const identity = deps.identity;
  const [counterparties, charge, rate] = await Promise.all([
    settled(() => checkCounterparties(purchase, signer, chainId, deps), null),
    identity
      ? settled(() => deps.charge(purchase.creditSalt, identity), { status: "unavailable" } as AuthorizedChargeResult)
      : null,
    purchase.price.kind === "mana" ? settled(() => deps.rate(chainId), null) : null,
  ]);
  const bounds =
    purchase.price.kind === "usd_pegged"
      ? { minCents: purchase.price.credits * CENTS_PER_CREDIT, maxCents: purchase.price.credits * CENTS_PER_CREDIT }
      : rate
        ? approximateChargeBounds(purchase.price.manaWei, rate)
        : null;
  const verdict = charge ? chargeVerdict(charge, bounds) : "unavailable";
  if (verdict !== "verified" && verdict !== "unavailable") {
    return {
      kind: "refused",
      rejection: {
        code: RPC_INVALID_PARAMS,
        kind: "charge_mismatch",
        message: `The "${method}" credits purchase was refused: ${CONFIRMED_MISMATCH[verdict]}`,
      },
    };
  }
  if (verdict !== "verified" || charge?.status !== "found" || !counterparties?.callbackAddresses) return generic;
  const { callbackAddresses, collections } = counterparties;
  // The collection the item comes from must be one Decentraland deployed: an address that merely has no code delivers
  // nothing, and the counterparty check alone would let that through. Its answer for the item's contract is reused; an
  // item contract it didn't ask about (one without code, say) is asked about here.
  const asset = purchase.asset.contractAddress;
  const fromCollection =
    collections.get(asset) ?? (await settled(() => deps.isCollection(asset, chainId), false));
  if (!fromCollection) return generic;
  const credits = BigInt(charge.charge.cents) / CENTS_PER_CREDIT;
  const pricing: CreditsPricing =
    purchase.price.kind === "mana" && rate
      ? { kind: "converted", credits, manaWei: purchase.price.manaWei, rate }
      : { kind: "exact", credits };

  const item = await deps.item(purchase.asset, chainId).catch(() => null);
  return { kind: "screen", review: { purchase, pricing, item, chainId, callbackAddresses } };
}

const MAX_ENTITY_BYTES = 256 * 1024;

/**
 * A collection item's name, rarity and thumbnail, from the node's catalyst (`/content/entities/active`), addressed by the
 * collection and item id in the signed trade. The thumbnail is served by content hash from the node itself, so nothing
 * the item's author wrote picks a host.
 */
export async function fetchCollectionItem(
  contractAddress: string,
  itemId: string,
  chainId: number,
  fetchImpl: typeof fetch = fetch,
): Promise<PurchasedItem> {
  // Polygon's items are `matic` URNs, and Amoy's `amoy` (itemUrn): no other chain's.
  const urn = chainId === POLYGON || chainId === AMOY ? itemUrn({ contractAddress, itemId, chainId }) : null;
  if (!urn) throw new Error(`Collection items aren't indexed on chain ${chainId}`);
  const res = await fetchImpl("/content/entities/active", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ pointers: [urn] }),
    signal: AbortSignal.timeout(10_000),
  });
  if (!res.ok) {
    await res.body?.cancel().catch(() => {});
    throw new Error(`The catalyst answered ${res.status}`);
  }
  const entities = JSON.parse(await readCapped(res, MAX_ENTITY_BYTES)) as unknown;
  const entity = Array.isArray(entities) ? (entities[0] as Record<string, unknown> | undefined) : undefined;
  const metadata = entity?.metadata as Record<string, unknown> | undefined;
  if (!entity || !metadata || typeof metadata !== "object") throw new Error(`No entity is deployed for ${urn}`);
  const thumbnailFile = typeof metadata.thumbnail === "string" ? metadata.thumbnail : "thumbnail.png";
  const content = Array.isArray(entity.content) ? (entity.content as Array<Record<string, unknown>>) : [];
  const hash = content.find((file) => file?.file === thumbnailFile)?.hash;
  const rarity = typeof metadata.rarity === "string" ? metadata.rarity.toLowerCase() : "";
  return {
    name: formatUntrustedLabel(metadata.name, 64),
    imageUrl: typeof hash === "string" && /^[A-Za-z0-9]{10,100}$/.test(hash) ? `/content/contents/${hash}` : "",
    rarity: RARITIES.has(rarity) ? rarity : "common",
  };
}
