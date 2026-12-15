// from: shop@94584a5c:app/src/pages/Cart.tsx (charge, chargeWithMana, withManaApprovals, the failure
//       accounting around partitionReservations), app/src/lib/buy.ts, app/src/lib/buy-gasless.ts
// Runs ONE confirmation group of a checkout through the foundation's per-group state machine
// (cart/machine: idle -> authorizing -> submitted -> pending -> confirmed | failed | expired), so every
// group completes, fails or stays pending on its own and a resume re-runs only the unfinished ones.
//
//  - A credits group authorizes ONE credit for the whole group (POST credit-authorizations/batch, with
//    the server's quoted cents per unit), then spends it in one useCredits: relayed by default, the
//    buyer's own transaction only for a self-custody wallet when the relay cannot run. A 402 is a
//    top-up, reported as such; nothing ever moves the group to MANA.
//  - A MANA group checks the MANA allowance its spender needs (a self-custody wallet is asked to
//    approve first, a managed wallet is never shown approval wording), then accepts or mints.
//  - `submit` is dispatched at the hand-off (the relayed signature, or right before the wallet is asked
//    to send). From then on the group is only watched; its credits are released only when nothing was
//    handed off, or its transaction mined and reverted. A relay that gave no usable answer, or a hash
//    with no receipt yet, leaves the group pending with its reservation kept.

import type { Hex } from "viem";

import { insufficientCredits, isShopApiError, creditsDisabled, creditOperationReused, creditPriceChanged, raisedBeforeTransport, tooManyLiveCredits } from "@shop/api/client";
import type { CreditBatchAuthorization, CreditBatchRequest } from "@shop/api/types";
import { prepareResume, resumePlan, type GroupEvent } from "@shop/cart/machine";
import type { CartGroup } from "@shop/cart/partition";
import type { CartStore } from "@shop/cart/store";
import type { GroupFailure, GroupProgress, PurchaseState } from "@shop/model/purchase";
import { authorizeUsdCreditGroup, cancelUsdIntents, fetchUserPurchases, type NamedAuthorization, type SignedSession } from "@shop/credits/credits";
import { gaslessEnabled } from "../chain/config";
import { isGaslessUnavailable, isSignatureDeclined } from "../chain/metatx";
import { assertSender, isNoSender, offRelayChain, relayRuns } from "../chain/sender";
import { accountCodeKind, isPendingTxError, isRevertedTxError, isWalletRefusal, RefusedBeforeWallet } from "../chain/wallet";
import { AuthorizationKind, getAuthorizationStatus, needsApprovalStep, ensureAuthorization, type ShopAuthorization } from "../lib/authorizations";
import { AllowanceShortError, AllowanceUnreadError, directAllowance, directGrantHold, DirectSaleHeldError, raiseDirectFloorLocked, SaleAllowanceUnreadError } from "../lib/directGrant";
import { manaAllowance } from "@shop/checkout/lib/allowance";
import { ASSET_TYPE } from "@shop/checkout/lib/trade";
import { friendlyError, isRejection, relayLimitText } from "@shop/checkout/lib/errors";
import { isWrongNetworkError } from "@shop/checkout/chain/wallet-network";
import { canPayGasItself } from "@shop/checkout/lib/wallet-kind";
import { chainContracts, requireContracts } from "../chain/contracts";
import { checkoutLineFor, purchaseTargetFor, toUnits, tradeManaPrice, type ResolvedLine } from "./cart";
import { buyManyWithCredits, CallNotKeptError, groupPurchases, type AnyPurchase, type BuiltUseCredits } from "./credits";
import { buyManyGasless, isSettlementPending, waitForSettlement } from "./gasless";
import { acceptPayingMana, manaSpenderFor, mintPayingMana, purchaseFor, SaleCancelledError, splitTerms, type MintToBuy } from "./mana";
import { assertReviewLive, ReviewEndedError } from "@shop/model/review";
import type { RailContext } from "./rail";
import { createSpendGuard, type SpendGuard } from "@shop/checkout/purchase/spend-guard";
import { isMetaTxPending, isMetaTxReverted } from "./tx-confirm";

/**
 * One approval a group needs before its sale. `direct`: off the relay's chain, where the buyer's wallet grants exactly
 * `requiredWei` (`grantDirect`), the most the sale can pull, and never in full; `usdPegged` when a USD-pegged price makes
 * that more than its quote; `replaces`, the short allowance other than zero read before the step, which the wallet first
 * clears (`grantDirect`'s `reset`), so it asks twice. `heldClearing`: this browser holds such a clearing whose outcome
 * isn't known (`directGrantHold`), which the step's grant reconciles before the wallet is asked anything, so neither a
 * count of prompts nor the allowance read before stands: `covered` when that allowance covers the sale (the clearing would
 * still mine before it), `short` when it doesn't.
 */
export type DirectApproval = { usdPegged: boolean; replaces?: bigint; heldClearing?: "covered" | "short" };

export type ApprovalRequest = { auth: ShopAuthorization; index: number; total: number; requiredWei: bigint; keyId: string; direct?: DirectApproval };

/**
 * Paying ONE unit with Credits and MANA together: a credit for the Credits part (`creditsCents` of the line's whole quote),
 * and the rest pulled from the buyer's MANA in the same useCredits. `confirmedWei`: the most MANA the buyer agreed to pay;
 * `session`: the signed session the node authorizes a part for. The credit must be exactly the node's share of the sale's
 * MANA (`splitTerms`), and both caps are encoded from it. It goes only through the fee-free relay, never from the wallet
 * instead. The MANA allowance for the gap is the caller's to have in place before the group runs.
 */
export type SplitPlan = {
  creditsCents: number;
  confirmedWei: bigint;
  session: SignedSession;
  /**
   * The credit the node issued, once checked to be the share it must be: before anything is signed for it. False: the
   * caller couldn't keep the purchase's record, so nothing is signed or sent and the credit is released.
   */
  onCredit?: (credit: { id: string; expiresAt: number }) => boolean | void;
  /**
   * The exact bytes the sale is about to send (the relayed execution as signed), before they go: false when the caller
   * couldn't keep their identity, and then nothing is sent and the credit is released.
   */
  onEnvelope?: (bytes: Hex) => boolean | void;
};

export type CheckoutDeps = {
  ctx: RailContext;
  store: CartStore;
  /** A self-custody wallet approves MANA spending explicitly; resolves true once the approval is granted. */
  requestApproval?: (request: ApprovalRequest) => Promise<boolean>;
  /**
   * Every MANA approval takes `requestApproval`'s step, a managed wallet's too: a host whose guard lets an approve go only
   * from the buyer's own authorization (the in-world shell's). Off, a managed wallet signs it without a step of ours.
   */
  approvalStepAlways?: boolean;
  guard?: SpendGuard;
  /** A credits group of one unit paid with Credits and MANA together (see SplitPlan); absent, credits pay it all. */
  split?: SplitPlan;
  /**
   * A credits group paid by its credits (no `split`): its credit and its useCredits as built, before anything is signed for
   * it, so the caller can keep what an execution must carry to count as this group's. False: the caller couldn't keep it,
   * and then nothing is signed or sent and the credit is released. Called again with the same terms if the wallet sends it
   * after the relay couldn't.
   */
  onCreditsCall?: (call: { creditId: string; expiresAt: number; built: BuiltUseCredits }) => boolean | void;
  /**
   * With `onCreditsCall`: the exact bytes the group's transaction is about to carry (the relayed execution as signed, or the
   * useCredits the wallet is handed), before they go. False: the caller couldn't keep their identity, and nothing is sent.
   * A group kept this way is its caller's to attribute: a revert of the hash it was answered is never taken as its own here.
   */
  onCreditsEnvelope?: (bytes: Hex) => boolean | void;
  /**
   * With `onCreditsCall`: the group won't be kept after all, because its transaction is about to be sent by a contract
   * account (a smart wallet), whose transaction carries its own call to itself, not the useCredits the group was kept with.
   * The caller drops what it kept, and the group is followed as any Credits group is. False: the caller couldn't do that,
   * and nothing is sent.
   */
  onCreditsUnkept?: () => boolean | void;
  /**
   * A UUID naming this credits group's authorization: the node keys it by the signer and this id, so the same request posted
   * again replays the same credit, and the same id with other lines is refused (`operation_reused`). With it, the request is
   * handed to `onAuthorizeDispatch` before each post; when no answer of the node's could be read, the same request is posted
   * once more (the node replays it if the first was carried out); and if that leaves it unknown too, or is itself refused,
   * the group ends `authUnknown`: the first post may have reserved a credit, and nothing here says otherwise. Absent, the
   * request and its failures are handled as they always were. One group at a time: `runGroup` alone runs a group under it
   * (runGroups and resumeCheckout run nothing with it).
   */
  operationId?: string;
  /** With `operationId`: how long one post may take, its answer read whole, before it is taken as unanswered (AUTHORIZE_MS). */
  authorizeTimeoutMs?: number;
  /**
   * With `operationId`: the exact request about to be posted (`attempt` 1, or 2 for the one retry), before it goes, so the
   * caller can keep that it may have been sent and what reproduces it. False: nothing is posted (on the retry, the group
   * ends `authUnknown`, as the first post may have reserved).
   */
  onAuthorizeDispatch?: (request: AuthorizationDispatch) => boolean | void;
  /**
   * The credit the node issued for this credits group, before anything else happens with it (no check, no signature). False:
   * the caller couldn't keep it, and then the credit is released and nothing is signed or sent.
   */
  onAuthorized?: (credit: { id: string; expiresAt: number }) => boolean | void;
};

/** How long one named authorization post may take, its answer read whole, before it counts as unanswered. */
export const AUTHORIZE_MS = 20_000;

/** A credits group's authorization request as it is about to be posted, with the signed session that goes beside it. */
export type AuthorizationDispatch = { operationId: string; attempt: 1 | 2; body: CreditBatchRequest; session?: SignedSession };

/** The MANA a unit's sale moves: a mint's price, or a MANA listing's after its coupon; null for a USD-pegged one. */
export function splitPriceOf(unit: ResolvedLine): bigint | null {
  if (unit.acquisition === "trade") return tradeManaPrice(unit.trade, unit.coupon);
  return BigInt(unit.priceWei);
}

export type TopUpNeeded = { requiredCents: number; balanceCents: number };

export type GroupResult =
  | { status: "confirmed"; txHash: string | null }
  | { status: "pending"; txHash: string | null }
  | {
      status: "failed";
      failure: GroupFailure;
      topUp?: TopUpNeeded;
      released: string[];
      /** Which of the node's refusals of the credit it was, when its caller acts on them apart. */
      refusal?: "priceChanged" | "operationReused" | "tooManyLive";
    }
  | { status: "skipped"; reason: string }
  /**
   * A group with an `operationId` whose credit the node may have reserved without the answer being read (deps.operationId):
   * nothing was signed or sent for it, and whether a credit exists is unknown until a request with the same id says so.
   */
  | { status: "authUnknown"; operationId: string };

const FALLBACK = "We couldn't complete this part of your purchase. Nothing was charged for it.";

function dispatchSafe(store: CartStore, keyId: string, event: GroupEvent): void {
  try {
    store.dispatch(keyId, event);
  } catch (e) {
    console.warn("[shop/checkout] ignored an out-of-order group event", keyId, event.type, e);
  }
}

function progressOf(store: CartStore, keyId: string): GroupProgress | null {
  return store.getSnapshot().checkout?.groups.find((g) => g.keyId === keyId) ?? null;
}

/** How long a read of the buyer's account may take before a kept group stops, nothing sent. */
export const ACCOUNT_READ_MS = 10_000;

/** Thrown before the wallet is handed anything when what the buyer's account is couldn't be read: nothing was sent. */
class AccountUnreadError extends Error {
  constructor() {
    super("We couldn't check your wallet's account, so nothing was sent and nothing was charged. Try again.");
    this.name = "AccountUnreadError";
  }
}

/**
 * What `ctx.buyer`'s account is on `chainId`, as `accountCodeKind` classifies the bytecode read; `unknown` too for a read
 * that fails or takes longer than ACCOUNT_READ_MS.
 */
async function accountKind(ctx: RailContext, chainId: number): Promise<"eoa" | "contract" | "unknown"> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<"late">((resolve) => (timer = setTimeout(() => resolve("late"), ACCOUNT_READ_MS)));
  try {
    const code = await Promise.race([ctx.reader.code(chainId as Parameters<RailContext["reader"]["code"]>[0], ctx.buyer), late]);
    return accountCodeKind(code);
  } catch {
    return "unknown";
  } finally {
    clearTimeout(timer);
  }
}

function failureFor(e: unknown, kind?: GroupFailure["kind"]): GroupFailure {
  if (kind) return { kind, message: friendlyError(e, FALLBACK, { sale: true }) };
  // The purchase stopped being its caller's (`RailContext.review` ended) before anything of it was sent.
  if (e instanceof ReviewEndedError) return { kind: "refused", message: e.message };
  // No one here may send it on its chain (chain/sender): refused before anything was signed or sent.
  if (isNoSender(e)) return { kind: "refused", message: e.message };
  // Off the relay's chain, an allowance unread before the step, or short or unread right before the sale, or a sale its
  // approval's record or lock held back: nothing was sent for it.
  if (e instanceof AllowanceUnreadError || e instanceof AllowanceShortError || e instanceof SaleAllowanceUnreadError || e instanceof DirectSaleHeldError) {
    return { kind: "refused", message: e.message };
  }
  if (isRejection(e) || isSignatureDeclined(e)) return { kind: "rejected", message: friendlyError(e, FALLBACK) };
  if (isShopApiError(e)) return { kind: "refused", message: friendlyError(e, FALLBACK, { sale: true }) };
  return { kind: "error", message: friendlyError(e, FALLBACK, { sale: true }) };
}

async function release(deps: CheckoutDeps, salts: string[]): Promise<string[]> {
  const guard = deps.guard;
  const free = guard ? salts.filter((s) => !guard.mayBeConsumed(s) && !guard.isInFlight(s)) : salts;
  if (free.length === 0) return [];
  try {
    await cancelUsdIntents(free, deps.ctx.client);
    return free;
  } catch (e) {
    console.warn("[shop/checkout] could not release reserved credits; they return when they expire", e);
    return [];
  }
}

function linesOf(group: CartGroup, resolved: Map<string, ResolvedLine>): ResolvedLine[] | null {
  const lines = group.lineIds.map((id) => resolved.get(id));
  return lines.every((l): l is ResolvedLine => !!l) ? lines : null;
}

type Asked =
  | { kind: "authorized"; auth: CreditBatchAuthorization }
  | { kind: "refused"; error: unknown }
  | { kind: "unkept" }
  | { kind: "unknown" };

/** An answer that doesn't name a credit as the node issues one; it is read as no answer. */
class UnreadableAuthorization extends Error {
  constructor() {
    super("The node's answer to the credit authorization couldn't be read.");
    this.name = "UnreadableAuthorization";
  }
}

/** A named attempt given up (timed out) before it was sent: thrown from its last check, so it never goes. */
class AttemptOver extends Error {
  constructor() {
    super("This attempt at the credit authorization was given up before it was sent.");
    this.name = "AttemptOver";
  }
}

/** A post that took longer than its bound, its answer not read whole: whatever comes of it later is never used. */
class AuthorizationTimedOut extends Error {
  constructor() {
    super("The credit authorization took too long to answer.");
    this.name = "AuthorizationTimedOut";
  }
}

const SALT = /^0x[0-9a-f]{64}$/i;

/** The credit as the node issues it: a bytes32 salt and a positive whole number of Unix seconds, read as they are. */
function readable(auth: CreditBatchAuthorization): CreditBatchAuthorization {
  const credit = (auth as { credit?: { id?: unknown; expiresAt?: unknown } } | null)?.credit;
  if (!credit || typeof credit.id !== "string" || !SALT.test(credit.id)) throw new UnreadableAuthorization();
  if (typeof credit.expiresAt !== "number" || !Number.isSafeInteger(credit.expiresAt) || credit.expiresAt <= 0) throw new UnreadableAuthorization();
  return auth;
}

/** A refusal the node gave in its own words: a 4xx carrying its envelope (`ok: false`, `error`). Nothing was reserved by it. */
function nodeRefusal(e: unknown): boolean {
  // A 408 is a request timed out on its way, whatever its body says: it may have been carried out.
  if (!isShopApiError(e) || e.status < 400 || e.status >= 500 || e.status === 408) return false;
  const body = e.body as { ok?: unknown; error?: unknown } | null;
  return body != null && typeof body === "object" && body.ok === false && typeof body.error === "string";
}

/**
 * Stopped before anything was posted: the confirmation had ended (checked again once the request was signed), the attempt
 * was given up while it was signed, or the client itself refused to send it (no sign-in). A remote answer never counts.
 */
function beforePost(e: unknown): boolean {
  return e instanceof ReviewEndedError || e instanceof AttemptOver || raisedBeforeTransport(e);
}

const OPERATION_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** `deps`' hook at a checkpoint: false, or a throw, is the caller not keeping it. */
function checkpoint(check: () => boolean | void): boolean {
  try {
    return check() !== false;
  } catch (e) {
    console.warn("[shop/checkout] a checkpoint couldn't keep the purchase", e);
    return false;
  }
}

/** A group's credit asked for as it always was (no operationId): its answer, or its refusal, whatever it is. */
async function authorizeOnce(post: (named?: NamedAuthorization) => Promise<CreditBatchAuthorization>): Promise<Asked> {
  try {
    return { kind: "authorized", auth: await post() };
  } catch (error) {
    return { kind: "refused", error };
  }
}

/**
 * One named post, bounded through its answer read whole: a credit as the node issues it, or a throw. Past `ms` it throws
 * AuthorizationTimedOut and the attempt is over: if it is still being signed, its last check (`beforeSend`) keeps it from
 * being sent; if it went, whatever it answers later is dropped. The confirmation is checked again at that last check too.
 */
async function postWithin(
  post: (named: NamedAuthorization) => Promise<CreditBatchAuthorization>,
  operationId: string,
  review: { live(): boolean },
  ms: number,
): Promise<CreditBatchAuthorization> {
  let over = false;
  const beforeSend = (): void => {
    if (over) throw new AttemptOver();
    assertReviewLive(review);
  };
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>(
    (_, reject) =>
      (timer = setTimeout(() => {
        over = true;
        reject(new AuthorizationTimedOut());
      }, ms)),
  );
  try {
    return readable(await Promise.race([post({ operationId, beforeSend }), late]));
  } finally {
    over = true;
    clearTimeout(timer);
  }
}

/**
 * A group's credit asked for under `operationId` (CheckoutDeps.operationId). The request is handed to the caller before each
 * post. A refusal in the node's own words, or a stop before anything was posted, is a refusal. Anything else (no answer, a
 * timeout, an abort, an answer that isn't the node's) may have reserved: the same request goes once more while the caller
 * lets it, and a credit then is the one the node keys by this id; anything else leaves it unknown, a refusal included,
 * because it speaks of the retry and the first post may still have reserved.
 */
async function authorizeNamed(
  deps: CheckoutDeps,
  operationId: string,
  items: CreditBatchRequest["items"],
  session: SignedSession | undefined,
  post: (named: NamedAuthorization) => Promise<CreditBatchAuthorization>,
): Promise<Asked> {
  const body: CreditBatchRequest = { items, source: "website", operationId };
  const ms = deps.authorizeTimeoutMs ?? AUTHORIZE_MS;
  const dispatch = (attempt: 1 | 2): boolean => checkpoint(() => deps.onAuthorizeDispatch?.({ operationId, attempt, body, ...(session ? { session } : {}) }));
  if (!dispatch(1)) return { kind: "unkept" };
  try {
    return { kind: "authorized", auth: await postWithin(post, operationId, deps.ctx.review, ms) };
  } catch (error) {
    if (beforePost(error) || nodeRefusal(error)) return { kind: "refused", error };
  }
  if (!deps.ctx.review.live() || !dispatch(2)) return { kind: "unknown" };
  try {
    return { kind: "authorized", auth: await postWithin(post, operationId, deps.ctx.review, ms) };
  } catch {
    return { kind: "unknown" };
  }
}

/** Credits group: one credit, one useCredits. */
async function runCreditsGroup(deps: CheckoutDeps, group: CartGroup, lines: ResolvedLine[]): Promise<GroupResult> {
  const { ctx, store } = deps;
  const guard = (deps.guard ??= createSpendGuard());
  const keyId = group.keyId;
  const units = toUnits(lines);
  const split = deps.split;
  // A split is one unit, at a fixed MANA price, through the relay: anything else stops before a credit is asked for.
  const splitPrice = split && units.length === 1 ? splitPriceOf(units[0]!) : null;
  if (split && (units.length !== 1 || splitPrice === null || !relayRuns(group.key.chainId, ctx.gasless ?? gaslessEnabled()))) {
    const failure: GroupFailure = {
      kind: "refused",
      message: units.length !== 1 ? "Credits and MANA together pay for one item at a time." : splitPrice === null ? "This item can't be paid with Credits and MANA together." : "Credits and MANA together need the fee-free relay, which isn't available right now.",
    };
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
  // Off the relay's chain, no credit is asked for a group that no wallet here may send (chain/sender).
  try {
    assertSender({ chainId: group.key.chainId, walletKind: ctx.walletKind, relayOnly: ctx.relayOnly });
  } catch (e) {
    const failure = failureFor(e);
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
  // Still its caller's purchase (`RailContext.review`: the listing the buyer reviewed): else no credit is asked for.
  if (!ctx.review.live()) {
    const failure = failureFor(new SaleCancelledError());
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
  const items = split ? [{ ...checkoutLineFor(units[0]!), creditsCents: split.creditsCents }] : units.map(checkoutLineFor);
  const post = (named?: NamedAuthorization) => authorizeUsdCreditGroup(items, "website", ctx.client, ctx.review, split?.session, named);
  // Named only with a UUID: an empty or malformed id, or a dispatch hook without one, starts nothing rather than run unnamed.
  if (named(deps) && !OPERATION_ID.test(deps.operationId ?? "")) {
    const failure: GroupFailure = { kind: "refused", message: "This purchase couldn't start. Nothing was charged." };
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
  const asked = named(deps) ? await authorizeNamed(deps, deps.operationId!, items, split?.session, post) : await authorizeOnce(post);
  if (asked.kind === "unknown") return { status: "authUnknown", operationId: deps.operationId! };
  if (asked.kind === "unkept") {
    const failure: GroupFailure = { kind: "refused", message: "This browser couldn't keep a record of this purchase, so it wasn't sent. Nothing was charged." };
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
  if (asked.kind === "refused") {
    const e = asked.error;
    const short = insufficientCredits(e);
    const refusal = creditPriceChanged(e) ? "priceChanged" : creditOperationReused(e) ? "operationReused" : tooManyLiveCredits(e) ? "tooManyLive" : undefined;
    const message = short
      ? "Your Credits balance does not cover this group. Top up to continue."
      : creditsDisabled(e)
        ? "Paying with Credits is unavailable right now. Try again in a moment."
        : refusal === "priceChanged"
          ? "The price changed since you confirmed it. Nothing was charged; check it again."
          : refusal === "operationReused"
            ? "This purchase was already started for other items. Nothing more was charged."
            : refusal === "tooManyLive"
              ? "You have too many purchases in progress. Complete or cancel one first."
              : undefined;
    const failure = message ? { kind: "refused" as const, message } : failureFor(e);
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [], ...(short ? { topUp: { requiredCents: short.requiredCents, balanceCents: short.balanceCents } } : {}), ...(refusal ? { refusal } : {}) };
  }
  const auth = asked.auth;
  const creditId = auth.credit.id;
  // The caller keeps the credit before anything else is done with it: unkept, it is released and nothing is signed.
  if (!checkpoint(() => deps.onAuthorized?.({ id: creditId, expiresAt: Math.floor(Number(auth.credit.expiresAt)) }))) {
    const failure: GroupFailure = { kind: "refused", message: "This browser couldn't keep a record of this purchase, so it wasn't sent. Nothing was charged." };
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: await release(deps, [creditId]) };
  }
  dispatchSafe(store, keyId, { type: "authorized", creditIds: [creditId] });
  const credit = { ...auth.credit };
  let purchases: AnyPurchase[];
  if (split) {
    // The credit is checked against the share it must be before anything is signed; the gap is what the buyer confirmed at most.
    let terms: { creditWei: bigint; gapWei: bigint };
    try {
      const unit = units[0]!;
      terms = splitTerms({ priceWei: splitPrice!, quotedCents: unit.quote.method === "credits" ? unit.quote.quoted : 0, partCents: split.creditsCents, credit, confirmedWei: split.confirmedWei });
    } catch (e) {
      const failure: GroupFailure = { kind: "refused", message: `${e instanceof Error ? e.message : "The terms changed."} Nothing was charged; check the price again.` };
      dispatchSafe(store, keyId, { type: "failed", failure });
      return { status: "failed", failure, released: await release(deps, [creditId]) };
    }
    if (split.onCredit?.({ id: credit.id, expiresAt: Math.floor(Number(credit.expiresAt)) }) === false) {
      const failure: GroupFailure = { kind: "refused", message: "This browser couldn't keep a record of this purchase, so it wasn't sent. Nothing was charged." };
      dispatchSafe(store, keyId, { type: "failed", failure });
      return { status: "failed", failure, released: await release(deps, [creditId]) };
    }
    purchases = [{ ...purchaseFor(purchaseTargetFor(units[0]!), [credit], terms.creditWei.toString()), maxUncreditedValue: terms.gapWei.toString() }];
  } else {
    purchases = units.map((u) => purchaseFor(purchaseTargetFor(u), [credit], auth.maxCreditedValue));
  }
  if (groupPurchases(purchases).length !== 1) {
    const failure: GroupFailure = { kind: "error", message: "These items no longer settle together. Review your cart again." };
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: await release(deps, [creditId]) };
  }

  let handedOff = false;
  let txHash: Hex | null = null;
  // The hand-off: after the relayed signature and before the relay is called, or right before the wallet is asked to send.
  // A purchase no longer its caller's by then (the wallet's wait included) sends nothing, and its credit goes back.
  const handoff = () => {
    if (handedOff) return;
    if (!ctx.review.live()) throw new SaleCancelledError();
    handedOff = true;
    guard.submitStarted(creditId);
    dispatchSafe(store, keyId, { type: "submit" });
  };
  const broadcast = (hash: Hex) => {
    txHash = hash;
    guard.broadcast(creditId, hash);
    dispatchSafe(store, keyId, { type: "hash", txHash: hash });
    dispatchSafe(store, keyId, { type: "observed" });
  };
  const chainId = group.key.chainId;
  let kept = !split && deps.onCreditsCall != null;
  const onBuilt = (built: BuiltUseCredits) => (kept ? deps.onCreditsCall!({ creditId, expiresAt: Math.floor(Number(credit.expiresAt)), built }) : undefined);
  // The bytes a kept group sends, kept before they go: only a revert of these very bytes can be its own.
  const keepEnvelope = (bytes: Hex): void => {
    if (deps.onCreditsEnvelope?.(bytes) === false) throw new CallNotKeptError();
  };
  // The fee-free way was tried and couldn't run, so the wallet's own transaction is its fallback.
  let fellBack = false;
  // The relay found the buyer's account to be a contract (a smart wallet).
  let smartWallet = false;
  // The wallet was handed the group's transaction (not the relay's signature): from here it may have sent it.
  let walletHandedOff = false;
  // Why it couldn't run, when the relay said (its daily limits), for the buyer to read beside the fallback's failure.
  let feeFreeNote: string | null = null;
  try {
    let settled = false;
    if (relayRuns(chainId, ctx.gasless ?? gaslessEnabled())) {
      try {
        await buyManyGasless(ctx, {
          purchases,
          onBuilt,
          onSigned: handoff,
          ...(split?.onEnvelope
            ? {
                onSignedCall: (call: { data: Hex }) => {
                  if (split.onEnvelope!(call.data) === false) throw new Error("This browser couldn't keep a record of this purchase, so it wasn't sent. Nothing was charged.");
                },
              }
            : kept && deps.onCreditsEnvelope
              ? { onSignedCall: (call: { data: Hex }) => keepEnvelope(call.data) }
              : {}),
          onBroadcast: ({ txHash: h }) => broadcast(h),
        });
        await waitForSettlement(ctx.reader, chainId, txHash!, ctx.wait);
        settled = true;
      } catch (e) {
        // A split never falls back to the wallet: it goes through the relay or not at all.
        const canFallBack = !split && isGaslessUnavailable(e) && e.reason !== "relayer-unreachable" && canPayGasItself(ctx.walletKind) && txHash === null;
        if (!canFallBack) throw e;
        fellBack = true;
        // The relay read the account and found it a contract: that answer stands, it is never read again.
        if (e.reason === "contract-account") smartWallet = true;
        feeFreeNote = relayLimitText(e);
        if (handedOff) {
          // The relay parsed our request and refused it: provably not broadcast. The direct rail is a new hand-off.
          handedOff = false;
          guard.submitFinished(creditId);
          dispatchSafe(store, keyId, { type: "failed", failure: { kind: "rejected", message: "The relay refused this purchase." } });
          dispatchSafe(store, keyId, { type: "authorize" });
          dispatchSafe(store, keyId, { type: "authorized", creditIds: [creditId] });
        }
      }
    }
    if (!settled) {
      // A contract account's transaction is a call to itself, which carries no useCredits to read: such a group is
      // followed as any Credits group is, never kept by a call it can't be found by. What the account is must be known
      // before the wallet is handed anything: the relay's answer, else a read that says so; one that can't, stops it.
      if (kept) {
        const account = smartWallet ? "contract" : await accountKind(ctx, chainId);
        if (account === "unknown") throw new AccountUnreadError();
        if (account === "contract") {
          if (deps.onCreditsUnkept?.() === false) throw new CallNotKeptError();
          kept = false;
        }
      }
      await buyManyWithCredits(ctx, {
        purchases,
        onBuilt,
        ...(kept && deps.onCreditsEnvelope ? { onDispatch: keepEnvelope } : {}),
        onHandoff: () => {
          // Checked before the wallet counts as handed the call: one refused here was never passed on.
          if (!ctx.review.live()) throw new SaleCancelledError();
          walletHandedOff = true;
          handoff();
        },
        onBroadcast: ({ txHash: h }) => broadcast(h),
      });
    }
    guard.submitFinished(creditId);
    dispatchSafe(store, keyId, { type: "confirmed", ...(txHash ? { txHash } : {}) });
    return { status: "confirmed", txHash };
  } catch (e) {
    guard.submitFinished(creditId);
    // Stopped before anything went: the caller couldn't keep the call or its bytes (refused), what the account is couldn't
    // be read (an error, which trying again reads anew), or the purchase stopped being its caller's. Nothing was sent, and
    // the credit goes back.
    if ((e instanceof CallNotKeptError || e instanceof AccountUnreadError || e instanceof ReviewEndedError) && txHash === null) {
      const failure: GroupFailure = { kind: e instanceof AccountUnreadError ? "error" : "refused", message: e.message };
      dispatchSafe(store, keyId, { type: "failed", failure });
      return { status: "failed", failure, released: await release(deps, [creditId]) };
    }
    // A split's revert, or a kept group's, is its caller's to attribute first: a reverted receipt for the hash the relay
    // answered may be some other transaction's, while this purchase's own can still land. Nothing is released here.
    if ((split || kept) && isRevertedTxError(e) && txHash) return { status: "pending", txHash };
    if (isRevertedTxError(e) && txHash) {
      guard.reverted(txHash);
      const failure: GroupFailure = { kind: "reverted", message: "The transaction failed on-chain and nothing was bought. The Credits held for it are released once the authorization expires and that is confirmed on chain." };
      dispatchSafe(store, keyId, { type: "failed", failure });
      return { status: "failed", failure, released: await release(deps, [creditId]) };
    }
    if (isSettlementPending(e) || isPendingTxError(e) || isMetaTxPending(e)) return { status: "pending", txHash };
    if (isGaslessUnavailable(e) && e.reason === "relayer-unreachable" && handedOff) {
      guard.unobservable(creditId);
      return { status: "pending", txHash: null };
    }
    if (txHash) return { status: "pending", txHash };
    // A kept group the wallet was handed, answered without a hash and without a refusal that proves nothing was sent: the
    // buyer's own in the wallet (4001, ACTION_REJECTED), or the page's guard refusing the request before passing it on.
    // Anything else (a disconnect, an abort or a "cancelled" after it broadcast, a timeout) may be on its way: held, its
    // credit kept, for its caller to find out by the node's record. What the buyer is told is another matter.
    if (kept && walletHandedOff && !isWalletRefusal(e) && !(e instanceof RefusedBeforeWallet)) {
      guard.unobservable(creditId);
      return { status: "pending", txHash: null };
    }
    const failure = handedOff ? { ...failureFor(e), kind: "rejected" as const } : failureFor(e);
    if (isWrongNetworkError(e)) {
      failure.message = friendlyError(e, FALLBACK);
      failure.switchTo = e.required;
      if (fellBack) {
        failure.feeFreeUnavailable = true;
        if (feeFreeNote) failure.feeFreeNote = feeFreeNote;
      }
    }
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: await release(deps, [creditId]) };
  }
}

type Spender = { spender: string; chainId: number; requiredWei: bigint; usdPegged: boolean };

/**
 * The MANA each spender of a group must be allowed to pull (the group total, per spender). Off the relay's chain that is
 * what the sale can pull, as the node sizes it (`manaAllowance`): a USD-pegged price's 2% more included, since the
 * buyer's wallet grants exactly that.
 */
function spendersOf(lines: ResolvedLine[]): Spender[] {
  const bySpender = new Map<string, Spender>();
  for (const unit of toUnits(lines)) {
    const target = purchaseTargetFor(unit);
    const { spender, chainId } = manaSpenderFor("mana", target);
    const quoted = unit.quote.method === "mana" ? unit.quote.amount : 0n;
    const usdPegged = target.kind === "trade" && Number(target.trade.received[0]?.assetType) === ASSET_TYPE.USD_PEGGED_MANA;
    const amount = offRelayChain(chainId) ? manaAllowance(quoted, usdPegged) : quoted;
    const key = `${chainId}:${spender}`;
    const entry = bySpender.get(key) ?? { spender, chainId, requiredWei: 0n, usdPegged: false };
    entry.requiredWei += amount;
    entry.usdPegged ||= usdPegged;
    bySpender.set(key, entry);
  }
  return [...bySpender.values()];
}

/** MANA group: allowance (explicit for a self-custody wallet), then accept or mint. */
async function runManaGroup(deps: CheckoutDeps, group: CartGroup, lines: ResolvedLine[]): Promise<GroupResult> {
  const { ctx, store } = deps;
  const keyId = group.keyId;
  const spenders = spendersOf(lines);
  try {
    // A group the relay can't run, that no wallet here may send, asks for no approval either.
    for (const { chainId } of spenders) assertSender({ chainId, walletKind: ctx.walletKind, relayOnly: ctx.relayOnly });
    const pending: { auth: ShopAuthorization; requiredWei: bigint; direct?: DirectApproval }[] = [];
    for (const { spender, chainId, requiredWei, usdPegged } of spenders) {
      const auth: ShopAuthorization = { kind: AuthorizationKind.Allowance, contractAddress: requireContracts(chainId).mana.address, spenderAddress: spender, chainId };
      if (offRelayChain(chainId)) {
        // A clearing this browser holds would mine before the sale: its step reconciles it first, even when the allowance
        // covers the sale. A record that can't be read may hold one: nothing is read or asked for.
        const hold = directGrantHold(auth, ctx.buyer);
        if (hold.state === "unreadable") throw new DirectSaleHeldError(hold.reason);
        // Off the relay's chain an allowance that can't be read, as of a block no older than the floor this browser keeps
        // for it (`directAllowance`), is not taken for enough: nothing is asked for or sent.
        const allowance = await directAllowance(auth, ctx.buyer, ctx.reader, hold.floor, ctx.wait?.sleep);
        if (allowance === null) throw new AllowanceUnreadError();
        // A sale of no MANA has no approval to reconcile a held clearing with: it is refused as the held clearing refuses it.
        if (hold.state === "held" && hold.leg === "reset" && requiredWei <= 0n) throw new DirectSaleHeldError("reset");
        if (hold.state === "held" && hold.leg === "reset") pending.push({ auth, requiredWei, direct: { usdPegged, heldClearing: allowance < requiredWei ? "short" : "covered" } });
        else if (allowance < requiredWei) pending.push({ auth, requiredWei, direct: { usdPegged, ...(allowance > 0n ? { replaces: allowance } : {}) } });
        continue;
      }
      const authorized = await getAuthorizationStatus(auth, ctx.buyer, requiredWei, ctx.reader).catch(() => true);
      if (!authorized) pending.push({ auth, requiredWei });
    }
    for (const [i, { auth, requiredWei, direct }] of pending.entries()) {
      // Each approval starts only while the purchase is still its caller's: the one before may have waited on the wallet.
      if (!ctx.review.live()) throw new SaleCancelledError();
      if (deps.approvalStepAlways === true || needsApprovalStep(ctx.walletKind, false)) {
        const granted = deps.requestApproval ? await deps.requestApproval({ auth, index: i + 1, total: pending.length, requiredWei, keyId, ...(direct ? { direct } : {}) }) : false;
        if (!granted) {
          const failure: GroupFailure = { kind: "rejected", message: "MANA spending was not approved, so nothing was bought." };
          dispatchSafe(store, keyId, { type: "failed", failure });
          return { status: "failed", failure, released: [] };
        }
      } else {
        // A managed wallet signs it without a step of ours: the review is read before the signature and once it is back.
        await ensureAuthorization({ auth, provider: ctx.provider, account: ctx.buyer, walletKind: ctx.walletKind, reader: ctx.reader, relayerUrl: ctx.relayerUrl, fetchImpl: ctx.fetchImpl, gasless: ctx.gasless, relayOnly: ctx.relayOnly, requiredWei, review: ctx.review });
      }
    }
    // The approvals waited on the wallet: a purchase no longer its caller's by now sends nothing.
    if (!ctx.review.live()) throw new SaleCancelledError();
  } catch (e) {
    const failure = failureFor(e);
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }

  let handedOff = false;
  let txHash: Hex | null = null;
  const onSigned = () => {
    if (handedOff) return;
    handedOff = true;
    dispatchSafe(store, keyId, { type: "submit" });
  };
  const onBroadcast = (hash: Hex) => {
    txHash = hash;
    dispatchSafe(store, keyId, { type: "hash", txHash: hash });
    dispatchSafe(store, keyId, { type: "observed" });
  };
  const units = toUnits(lines);
  const required = spenders.reduce((sum, s) => sum + s.requiredWei, 0n);
  try {
    let hash: Hex;
    if (group.key.call.kind === "storeBuy") {
      const mints: MintToBuy[] = units.map((u) => {
        const t = purchaseTargetFor(u);
        if (t.kind !== "store") throw new Error("A store group holds only mints");
        return t.mint;
      });
      hash = await mintPayingMana(ctx, { mints, chainId: group.key.chainId, requiredManaWei: required, onSigned, onBroadcast });
    } else {
      const targets = units.map(purchaseTargetFor);
      const trades = targets.flatMap((t) => (t.kind === "trade" ? [t.trade] : []));
      const coupons = targets.flatMap((t) => (t.kind === "trade" && t.coupon ? [t.coupon] : []));
      hash = await acceptPayingMana(ctx, { trades, coupons: coupons.length ? coupons : undefined, requiredManaWei: required, onSigned, onBroadcast });
    }
    if (!txHash) onBroadcast(hash);
    dispatchSafe(store, keyId, { type: "confirmed", txHash: hash });
    return { status: "confirmed", txHash: hash };
  } catch (e) {
    if ((isRevertedTxError(e) || isMetaTxReverted(e)) && txHash) {
      const failure: GroupFailure = { kind: "reverted", message: "The transaction failed on-chain. Nothing was bought and no MANA was spent." };
      dispatchSafe(store, keyId, { type: "failed", failure });
      return { status: "failed", failure, released: [] };
    }
    if (isMetaTxPending(e) || isPendingTxError(e) || txHash) return { status: "pending", txHash };
    if (isGaslessUnavailable(e) && e.reason === "relayer-unreachable" && handedOff) return { status: "pending", txHash: null };
    const failure = handedOff ? { ...failureFor(e), kind: "rejected" as const } : failureFor(e);
    dispatchSafe(store, keyId, { type: "failed", failure });
    return { status: "failed", failure, released: [] };
  }
}

/** Run one idle/failed/expired group. `resolved` maps cart line ids to their settlement material. */
export async function runGroup(deps: CheckoutDeps, group: CartGroup, resolved: Map<string, ResolvedLine>): Promise<GroupResult> {
  const progress = progressOf(deps.store, group.keyId);
  if (!progress) return { status: "skipped", reason: "not in this checkout" };
  if (!["idle", "failed", "expired"].includes(progress.status)) return { status: "skipped", reason: progress.status };
  const lines = linesOf(group, resolved);
  if (!lines) return { status: "skipped", reason: "a line could not be resolved for settlement" };
  deps.store.dispatch(group.keyId, { type: "authorize" });
  return group.key.method === "credits" ? runCreditsGroup(deps, group, lines) : runManaGroup(deps, group, lines);
}

/** Why no group ran: a named authorization runs one group at a time, through runGroup. */
export const NAMED_ONE_AT_A_TIME = "a named authorization runs one group at a time";
const named = (deps: CheckoutDeps): boolean => deps.operationId !== undefined || deps.onAuthorizeDispatch !== undefined;

/** Why a group didn't run: another group of the checkout was handed off and isn't confirmed yet. */
export const AFTER_PENDING = "another part of this checkout is still being confirmed";

/** Whether a group of the checkout was handed off and isn't confirmed yet. */
function inFlight(store: CartStore): boolean {
  return (store.getSnapshot().checkout?.groups ?? []).some((g) => g.status === "submitted" || g.status === "pending");
}

/**
 * The checkout's groups, one after another, none while another of its groups is in flight. A relayed group signs
 * against the meta-transaction nonce the chain holds now, which a group handed off but not mined hasn't moved yet,
 * so a group signed meanwhile could take the same nonce, and one of the two would revert. The groups that wait
 * stay ready for another confirmation, once the one in flight is settled. `onResult` follows each group's result.
 */
export async function runGroups(
  deps: CheckoutDeps,
  groups: CartGroup[],
  resolved: Map<string, ResolvedLine>,
  onResult?: (group: CartGroup, result: GroupResult) => void,
): Promise<Record<string, GroupResult>> {
  const results: Record<string, GroupResult> = {};
  // A named authorization is one group's (CheckoutDeps.operationId): a batch would hand its id to other lines, and run on
  // after an unknown one. Nothing runs, nothing is dispatched.
  if (named(deps)) {
    for (const group of groups) results[group.keyId] = { status: "skipped", reason: NAMED_ONE_AT_A_TIME };
    return results;
  }
  for (const group of groups) {
    const status = progressOf(deps.store, group.keyId)?.status;
    const idle = status === "idle" || status === "failed" || status === "expired";
    const result: GroupResult = idle && inFlight(deps.store) ? { status: "skipped", reason: AFTER_PENDING } : await runGroup(deps, group, resolved);
    results[group.keyId] = result;
    onResult?.(group, result);
  }
  return results;
}

/**
 * The approval whose floor an off-relay MANA sale raises once confirmed: the buyer's MANA on its chain for its own spender,
 * with the buyer and locks it was sent with. Null for any other group, and for a restored one whose chain has no MANA in the
 * book or whose spender isn't a string: then only that floor is skipped.
 */
function directFloorScope(key: Partial<GroupProgress["key"]>, chainId: number, ctx: CheckoutDeps["ctx"]) {
  if (key.method !== "mana" || !offRelayChain(chainId) || typeof key.contract !== "string") return null;
  const mana = chainContracts(chainId)?.mana.address;
  if (!mana) return null;
  const auth: ShopAuthorization = { kind: AuthorizationKind.Allowance, contractAddress: mana, spenderAddress: key.contract, chainId };
  return { auth, buyer: ctx.buyer, locks: ctx.locks };
}

/**
 * Follow a group that may have been broadcast. With a hash: its receipt (a late receipt confirms it).
 * Without one (the relay gave no usable answer): the credit's own record, since the server reconciles
 * the chain's CreditUsed events; a MANA group without a hash stays pending, honestly unknown.
 * A MANA sale off the relay's chain seen confirmed here raises its approval's floor to its receipt's block, as its own
 * wait would have (`raiseDirectFloorLocked`), for the buyer and scope it was sent with: a node behind it would answer the
 * allowance it spent. That bookkeeping never touches the outcome: the sale is confirmed whatever it meets. A group restored
 * from storage is checked only as far as its account and shape (`readCheckout`): one with no chain to follow its hash on
 * stays pending, no chain guessed, and one whose chain or spender names no approval here is followed all the same, its
 * floor alone skipped (`directFloorScope`).
 */
export async function watchGroup(deps: CheckoutDeps, progress: GroupProgress): Promise<GroupResult> {
  const { ctx, store } = deps;
  if (progress.status !== "submitted" && progress.status !== "pending") return { status: "skipped", reason: progress.status };
  if (progress.txHash) {
    const key: Partial<GroupProgress["key"]> | undefined = progress.key;
    if (!key || typeof key.chainId !== "number" || !Number.isSafeInteger(key.chainId)) return { status: "pending", txHash: progress.txHash };
    const chainId = key.chainId;
    const direct = directFloorScope(key, chainId, ctx);
    let block: bigint;
    try {
      block = (await waitForSettlement(ctx.reader, chainId, progress.txHash, ctx.wait)).blockNumber;
    } catch (e) {
      if (isRevertedTxError(e)) {
        const failure: GroupFailure = { kind: "reverted", message: "The transaction failed on-chain. Nothing was bought." };
        dispatchSafe(store, progress.keyId, { type: "failed", failure });
        const released = key.method === "credits" ? await release(deps, progress.creditIds) : [];
        return { status: "failed", failure, released };
      }
      return { status: "pending", txHash: progress.txHash };
    }
    if (direct) await raiseDirectFloorLocked(direct.auth, direct.buyer, block, direct.locks);
    dispatchSafe(store, progress.keyId, { type: "confirmed", txHash: progress.txHash });
    return { status: "confirmed", txHash: progress.txHash };
  }
  // A restored record is stored data: with no key, or Credits IDs that aren't a list of IDs, nothing names what to look
  // for, so it stays pending with nothing read or changed.
  const restored: Partial<GroupProgress["key"]> | undefined = progress.key;
  const ids: unknown = progress.creditIds;
  const creditIds = Array.isArray(ids) && ids.length > 0 && ids.every((id) => typeof id === "string" && id.length > 0) ? (ids as string[]) : null;
  if (!restored || restored.method !== "credits" || !creditIds) return { status: "pending", txHash: null };
  try {
    const { items } = await fetchUserPurchases(ctx.buyer, { all: true, first: 50 }, ctx.client);
    const mine = items.filter((p) => creditIds.includes(p.id));
    const settled = mine.find((p) => p.status === "SETTLED");
    if (settled) {
      if (settled.txHash) dispatchSafe(store, progress.keyId, { type: "hash", txHash: settled.txHash });
      dispatchSafe(store, progress.keyId, { type: "confirmed", ...(settled.txHash ? { txHash: settled.txHash } : {}) });
      return { status: "confirmed", txHash: settled.txHash };
    }
    const expired = mine.length > 0 && mine.every((p) => p.status === "EXPIRED" && !p.submittedTxHash);
    if (expired && progress.status === "submitted") {
      // Expired with no consumption indexed past its expiry: the signed purchase can no longer land.
      // That is not proof it was never sent, only that it was never spent.
      const failure: GroupFailure = { kind: "rejected", message: "This part of your purchase expired before it was spent on chain. Nothing was bought, and its Credits were returned." };
      dispatchSafe(store, progress.keyId, { type: "failed", failure });
      return { status: "failed", failure, released: [] };
    }
  } catch {
    // Unreadable history is not an answer.
  }
  return { status: "pending", txHash: null };
}

/**
 * Groups left `authorizing` (a reload or a closed tab between the credit and its hand-off) hold a reserved
 * credit nothing was sent with: cancel those credits and put the groups back to idle, so no path that
 * starts them again authorizes a second credit next to the stranded one.
 */
export async function releaseAuthorizing(deps: CheckoutDeps, state: PurchaseState): Promise<PurchaseState> {
  const plan = resumePlan(state);
  if (plan.release.length) await release(deps, plan.release);
  const next = prepareResume(state);
  deps.store.replaceCheckout(next);
  return next;
}

/**
 * Resume a checkout after an interruption (a declined prompt, a reload, a closed tab): credits
 * authorized for groups nothing was handed off for are released first, broadcast groups are watched,
 * and only unfinished groups run again. `groups` are the current partition's groups for those lines.
 */
export async function resumeCheckout(
  deps: CheckoutDeps,
  state: PurchaseState,
  groups: CartGroup[],
  resolved: Map<string, ResolvedLine>,
): Promise<Record<string, GroupResult>> {
  const results: Record<string, GroupResult> = {};
  if (named(deps)) {
    for (const group of groups) results[group.keyId] = { status: "skipped", reason: NAMED_ONE_AT_A_TIME };
    return results;
  }
  const plan = resumePlan(state);
  await releaseAuthorizing(deps, state);
  for (const watching of plan.watch) results[watching.keyId] = await watchGroup(deps, watching);
  // What still runs waits while a watched group is in flight (runGroups).
  const runnable: CartGroup[] = [];
  for (const run of plan.run) {
    const group = groups.find((g) => g.keyId === run.keyId);
    if (group) runnable.push(group);
    else results[run.keyId] = { status: "skipped", reason: "the cart changed; review it again" };
  }
  Object.assign(results, await runGroups(deps, runnable, resolved));
  for (const done of plan.done) results[done.keyId] = { status: "confirmed", txHash: done.txHash };
  return results;
}
