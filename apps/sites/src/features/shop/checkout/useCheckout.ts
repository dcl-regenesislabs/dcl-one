// from: shop@94584a5c:app/src/pages/Cart.tsx (checkout, confirmPurchase, chargeOrTopUp, the sign-in and
//       top-up resumes), app/src/hooks/useCartAvailability.ts
import { NO_REVIEW, type ReviewToken } from "@shop/model/review";
import { useReviewAttempts } from "@dcl/one-ui/apps/shop/checkout/useReviewAttempts";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { partitionCart, type CartGroup, type CartPartition, type LineRefusal } from "@shop/cart/partition";
import { type LineChange, type OfferFetcher } from "@shop/cart/revalidate";
import { useCartRevalidation } from "../cart/revalidate";
import { checkoutSummary, type CheckoutSummary } from "@shop/cart/machine";
import { useCart, useShopWallet, type ShopWalletState } from "@dcl/one-ui/apps/shop/wallet-account";
import { offerQuote, type CartLine, type GroupProgress, type PurchaseOffer, type PurchaseState } from "@shop/model/purchase";
import { PAYMENT_METHODS, type Eligibility, type PaymentMethod, type Session } from "@shop/model/settlement";
import { outageText } from "@shop/payment/copy";
import { presentPayment, presentUnpriced, shownRule, type PaymentPresentation } from "@shop/payment/present";
import { ruleFor } from "@shop/payment/rule";
import { assetKindOf } from "@shop/discovery/cardPrice";
import { subscribeWallet, TRANSIENT_DISCONNECT_CODE } from "@web-core/auth/wallet-events";
import { cancelUsdIntents, type UsdBalance } from "@shop/credits/credits";
import { manaRelayed, shownManaBalance, useBalance, useManaBalance } from "../credits/hooks";
import { bindTopUpReturn, stashTopUpReturn } from "../credits/returns";
import { settlementChainId } from "@/data/lib/shop/checkout/chain/config";
import { stashResumeIntent, takeResumeIntent } from "@web-core/shop-auth-return";
import { invalidateAfterPurchase } from "@shop/checkout/lib/after-purchase";
import { setAuthorization, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import { grantDirect, type DirectGrantLeg } from "@dcl/one-ui/apps/shop/checkout/lib/directGrant";
import { RESUME_CART_KEY, reviewCart, type CartReview, type ResolvedLine } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import { releaseAuthorizing, resumeCheckout, runGroups, watchGroup, type ApprovalRequest, type CheckoutDeps, type GroupResult } from "@dcl/one-ui/apps/shop/checkout/purchase/executor";
import type { RailContext } from "@dcl/one-ui/apps/shop/checkout/purchase/rail";
import { purchaseIntent } from "@dcl/one-ui/apps/shop/checkout/purchase/intent";
import { confirmIntent, intentProvider } from "@shop/market/lib/intentProvider";
import type { PurchaseIntent } from "@shop/market/lib/purchaseIntent";
import { createSpendGuard } from "@shop/checkout/purchase/spend-guard";
import { useShopServices } from "./services";
import { cartOfferFetcher, useOfferSource } from "../detail/offers";
import { useCreditsManaSplit } from "@dcl/one-ui/apps/shop/flags";
import { lineAudience, needsMarketplace } from "@shop/market/access-rule";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import type { UsdCents } from "@shop/model/money";
import { creditsCeil } from "@shop/model/money";

/** The blocker of a cart the credit balance does not cover: the summary offers a top-up instead of stating it. */
export const CREDITS_SHORT = "Your Credits balance doesn't cover the Credits part of this cart.";

export type ReviewState =
  | { kind: "empty" }
  | { kind: "outage"; reason: "no-quote-route" | "failed" }
  /** `seenRecently`: each line shows the offer the buyer saw moments ago until the check ends (see useCartRevalidation). */
  | { kind: "checking"; seenRecently: boolean }
  | { kind: "changed"; changes: LineChange[] }
  | { kind: "current" };

export type PurchasedLine = {
  lineId: string;
  name: string;
  thumbnail?: string;
  href?: string;
  quantity: number;
  method: PaymentMethod;
  keyId: string;
  creator?: string;
  category?: string;
  urn?: string;
  contractAddress?: string;
  itemId?: string;
  credits?: number;
};

/** A line as the cart store holds it for a review: there or not, with its quantity and chosen payment method. */
function cartTermsOf(line: CartLine | undefined): string {
  return line ? `${line.quantity}|${line.method ?? ""}` : "missing";
}

/**
 * A line's priced terms for a review that pays it with `method`: its quantity, that method's quote, and whether the cart
 * would still sell it so (`partitionCart`'s eligibility and stock checks: no offer, too few left, the method or its quote
 * withdrawn). Balances stay out of it: the run spends them itself.
 */
function pricedTermsOf(line: CartLine | undefined, offer: PurchaseOffer | null | undefined, method: PaymentMethod, session: Session): string {
  if (!line) return "missing";
  const quote = offer ? offerQuote(offer, method) : null;
  const price = !quote ? "none" : quote.method === "credits" ? `credits:${quote.quoted}` : `mana:${quote.amount}`;
  const refusal = partitionCart([{ line: { ...line, method }, offer: offer ?? null }], session, { everyMethod: true }).refused[0]?.code ?? "sellable";
  return [line.quantity, method, price, refusal].join("|");
}

/** What one confirmation reviewed (see `useCheckout`'s `reviewedCart`). */
type ReviewedCart = {
  /** The signed-in buyer. */
  buyer: string;
  /** A web3 session's wallet account, the one that signs: the buyer's. Null for a session that signs on its own. */
  wallet: string | null;
  /** Each line it pays: as the cart store held it, as it was priced, and the method its group pays. */
  lines: Map<string, { cart: string; priced: string; method: PaymentMethod }>;
};

/**
 * Narrows a review to the groups its run buys, keeping the terms recorded at confirmation. A line settlement left out
 * (stale, sold) is no longer what the buyer is buying: the fresh quote its revalidation brings must not end the groups
 * that run. Called right after settlement, before the run awaits anything else, so no new quote can land in between.
 */
function narrowReview(reviewed: ReviewedCart | null, runnable: CartGroup[]): void {
  if (!reviewed) return;
  const kept = new Set(runnable.flatMap((g) => g.lineIds));
  for (const id of [...reviewed.lines.keys()]) if (!kept.has(id)) reviewed.lines.delete(id);
}

/** The lines of groups already sent: no longer the review's, followed to the end and removed by the checkout once bought. */
function sentLines(state: PurchaseState | null): Set<string> {
  return new Set((state?.groups ?? []).filter((g) => g.status === "submitted" || g.status === "pending" || g.status === "confirmed").flatMap((g) => g.lineIds));
}

/**
 * `grant`: off the relay's chain, `onLeg` is told which approval the wallet is about to be asked for (once its fee checked
 * out), and `onCleared` once a clearing of the earlier approval mined.
 */
export type PendingApproval = {
  request: ApprovalRequest;
  grant(onLeg?: (leg: DirectGrantLeg) => void, onCleared?: () => void): Promise<void>;
  resolve(granted: boolean): void;
};

export type CheckoutView = {
  wallet: ShopWalletState;
  session: Session;
  account: string | null;
  lines: CartLine[];
  /** The lines only the Marketplace sells, kept out of pricing and payment while it is off for this visitor. */
  offMarket: string[];
  /** The same lines while access is not `on` yet: `offMarket` once it is off, still waiting while it is pending. */
  heldBack: string[];
  offers: Record<string, PurchaseOffer | null>;
  views: Record<string, PaymentPresentation | null>;
  partition: CartPartition | null;
  refusedByLine: Record<string, LineRefusal>;
  review: ReviewState;
  /** The lines (with their quantities and methods) the last finished price check priced (`revalidationIdentity`). */
  pricedFor: string | null;
  changesByLine: Record<string, LineChange[]>;
  balance: UsdBalance | undefined;
  balanceError: boolean;
  manaBalance: bigint | null;
  /** The MANA the cart's MANA rail may spend: a web3 wallet's own; a web2 account's only through the relay, as read. */
  railManaBalance: bigint | null;
  checkout: PurchaseState | null;
  summary: CheckoutSummary | null;
  results: Record<string, GroupResult>;
  settlementIssues: Pick<CartReview, "unavailable" | "own" | "stale" | "unsupported" | "noPrice"> | null;
  topUp: { shortCents: UsdCents } | null;
  approval: PendingApproval | null;
  running: boolean;
  reviewChanges: LineChange[];
  quoteOutage: PaymentMethod[];
  blockers: string[];
  /** The same reasons with their kind, for a screen that shows only those it can act on (Buy now's dialog). */
  blocks: Blocker[];
  canConfirm: boolean;
  canResume: boolean;
  walletNeededKeys: string[];
  /** Null puts the line back on its default way to pay (credits where the rule allows them). */
  setMethod(lineId: string, method: PaymentMethod | null): void;
  setQuantity(lineId: string, quantity: number): void;
  remove(lineId: string): void;
  clear(): void;
  revalidate(): void;
  acceptChanges(): void;
  confirm(): Promise<void>;
  /** A payment the buyer started by hand: a resume armed by sign-in must not start a second one. */
  holdAutoConfirm(): void;
  resume(): Promise<void>;
  /** CHECK AGAIN: follows the groups in flight and starts nothing. */
  checkAgain(): Promise<void>;
  discardCheckout(): Promise<void>;
  dismissTopUp(): void;
  stashForTopUp(): void;
  /** The pack order that top-up created: only its grant brings the buyer back to this cart. */
  bindTopUp(orderId: string): void;
};

const NO_OFFERS: OfferFetcher = async () => ({});

/** Why the checkout cannot confirm yet: what kind of reason it is, and the cart's words for it. */
export type BlockerKind =
  | "signIn"
  | "offMarket"
  | "accountMismatch"
  | "outage"
  | "checking"
  | "priceChanged"
  | "itemsChanged"
  | "quoteOutage"
  | "methodNotAllowed"
  | "refused"
  | "creditsShort"
  | "manaHeld"
  | "reconnect"
  | "inFlight"
  | "running";
export type Blocker = { kind: BlockerKind; text: string };

const IN_FLIGHT = "A purchase from this cart is still being confirmed.";
export const OFF_MARKET = "Resales can't be bought in the Shop right now. Remove them to continue.";
const CHECKING = "Checking prices and availability…";
const NONE: string[] = [];
const RUNNING = "Purchase in progress…";

export function lineRule(line: CartLine, session: Session): Eligibility {
  const kind = line.listing.rentalId ? "rental" : assetKindOf(line.display.category ?? "");
  const sale = line.asset.token.kind === "item" ? "primaryMint" : kind === "name" && line.listing.name ? "primaryNameRegistration" : "secondary";
  // a store sale (an item) or a listed trade is relayed; anything else (a legacy order, a rental, no listing named) is
  // counted as the buyer's own wallet's, as a card counts it
  return ruleFor({ asset: line.asset, kind, sale, bundle: false, settlement: [] }, session, line.asset.token.kind === "item" || !!line.listing.tradeId);
}

function inProgress(state: PurchaseState | null): boolean {
  return !!state && state.groups.some((g) => g.status !== "confirmed");
}

export function useCheckout(
  opts: {
    onComplete?(purchased: PurchasedLine[], results: Record<string, GroupResult>, groups: Pick<CartGroup, "keyId" | "key">[]): void;
    autoConfirm?: boolean;
    /** False for a checkout that is not the cart's (Buy now's one-line one): it never takes the cart's resume hand-off. */
    claimsCartResume?: boolean;
    /**
     * The page has moved from what the buyer reviewed (Buy now's listing). Each confirmation begins a review token
     * (`useReviewAttempts`) that every approval, credit and sale of its run reads; this revokes it at once, and it stays
     * revoked, so nothing more of that run is signed for or sent. The token also ends when the checkout goes.
     */
    changed?: boolean;
  } = {},
): CheckoutView {
  const services = useShopServices();
  const wallet = useShopWallet();
  const qc = useQueryClient();
  const { session, account } = wallet;
  const snapshot = useCart((s) => s, services.cart);
  const allLines = snapshot.lines;
  const checkout = snapshot.checkout;
  // A resale or a rental saved before is the Marketplace's (market/access.tsx): until it is on for this visitor the
  // line is neither priced nor bought. Off, it blocks the checkout until removed; pending, the cart is still checking.
  // Everything below prices and pays `lines`.
  // Each line by its own audience: a Polygon resale spends Polygon MANA, a rental or an Ethereum line needs web3.
  const manaAccess = useMarketplaceAccess("mana");
  const web3Access = useMarketplaceAccess("web3");
  const lineAccess = useCallback((line: CartLine) => (lineAudience(line) === "web3" ? web3Access : manaAccess), [manaAccess, web3Access]);
  const heldBack = useMemo(() => allLines.filter((l) => needsMarketplace(l) && lineAccess(l) !== "on").map((l) => l.id), [allLines, lineAccess]);
  const offMarket = useMemo(() => {
    const off = allLines.filter((l) => needsMarketplace(l) && lineAccess(l) === "off").map((l) => l.id);
    return off.length ? off : NONE;
  }, [allLines, lineAccess]);
  const lines = useMemo(() => (heldBack.length ? allLines.filter((l) => !heldBack.includes(l.id)) : allLines), [allLines, heldBack]);

  const balanceQuery = useBalance(account);
  // A web3 wallet's MANA, or a web2 account's: the account that holds MANA is offered it (offersMana).
  const manaQuery = useManaBalance(session.kind !== "signedOut" ? account : null, settlementChainId());
  const balance = balanceQuery.data;
  const manaBalance = manaQuery.data ?? null;
  // What decides whether MANA is shown (with the relay off a web2 account is shown none; its lines then ask how to pay).
  const relayed = manaRelayed(services.gasless);
  const shownMana = shownManaBalance(session, manaBalance, relayed);

  const source = useOfferSource();
  const fetchOffers = useMemo(() => services.fetchOffers === undefined ? cartOfferFetcher(source, session) : services.fetchOffers, [services.fetchOffers, source, session]);
  const revalidation = useCartRevalidation(lines, session, fetchOffers ?? NO_OFFERS, {
    enabled: !!fetchOffers && lines.length > 0,
    revision: wallet.revision,
    onSeen: (lineId, offer) => services.cart.markSeen(lineId, offer),
  });

  const offers = useMemo(() => {
    const out: Record<string, PurchaseOffer | null> = {};
    for (const line of lines) {
      const fresh = Object.prototype.hasOwnProperty.call(revalidation.offers, line.id) ? revalidation.offers[line.id] : undefined;
      out[line.id] = fresh !== undefined ? fresh : line.seen;
    }
    return out;
  }, [lines, revalidation.offers]);

  // A web2 account's MANA choice waits for its MANA read (until then MANA isn't offered to it): the cart is still checking
  // rather than refusing the line. The choice is the line's saved method, else the rule's default for its priced offer
  // (a bundle's or a resale's is MANA), else for what the line itself says. A read that fails leaves MANA out, and the line
  // asks how to pay.
  const manaReading =
    session.kind === "web2" &&
    relayed &&
    manaQuery.isLoading &&
    allLines.some((l) => {
      const offer = offers[l.id];
      return (l.method ?? (offer ? ruleFor(offer, session).default : lineRule(l, session).default)) === "mana";
    });

  const unpriced = !fetchOffers || revalidation.status === "failed";
  // Credits and MANA together, as this render holds the rollout: the MANA option's split and the cart's note about it.
  const split = useCreditsManaSplit();
  const views = useMemo(() => {
    const out: Record<string, PaymentPresentation | null> = {};
    for (const line of lines) {
      const offer = offers[line.id];
      out[line.id] = offer
        ? presentPayment(offer, session, { creditsBalance: balance?.balanceCents ?? null, manaBalance: shownMana, split, report: () => {} })
        : unpriced
          ? presentUnpriced(shownRule(lineRule(line, session), session, shownMana))
          : null;
    }
    return out;
  }, [lines, offers, session, balance?.balanceCents, shownMana, unpriced, split]);

  // The cart's lines priced into settlement groups, as the buyer would pay them now.
  const priceCart = useCallback(
    (ls: CartLine[]) =>
      partitionCart(
        ls.map((line) => ({ line, offer: offers[line.id] ?? null })),
        session,
        { creditsBalance: balance?.balanceCents ?? null, manaBalance: shownMana, report: () => {} },
      ),
    [offers, session, balance?.balanceCents, shownMana],
  );
  const partition = useMemo(() => (lines.length === 0 ? null : priceCart(lines)), [lines, priceCart]);

  // While a web2 account's MANA read is pending, a line saved as MANA is refused only because MANA isn't offered yet: the
  // refusal waits for the read (the cart is checking meanwhile), and every other refusal shows.
  const refusals = useMemo(
    () => (partition?.refused ?? []).filter((r) => !(manaReading && r.code === "methodNotAllowed" && r.method === "mana")),
    [partition, manaReading],
  );
  const refusedByLine = useMemo(() => Object.fromEntries(refusals.map((r) => [r.lineId, r])), [refusals]);

  const review: ReviewState = useMemo(() => {
    if (allLines.length === 0) return { kind: "empty" };
    if (lines.length === 0) return { kind: "current" };
    if (!fetchOffers) return { kind: "outage", reason: "no-quote-route" };
    if (manaReading) return { kind: "checking", seenRecently: false };
    switch (revalidation.status) {
      case "idle":
      case "checking":
        return { kind: "checking", seenRecently: revalidation.status === "checking" && revalidation.seenRecently };
      case "failed":
        return { kind: "outage", reason: "failed" };
      case "changed":
        return { kind: "changed", changes: revalidation.changes };
      case "current":
        return { kind: "current" };
    }
  }, [allLines.length, lines.length, fetchOffers, manaReading, revalidation.status, revalidation.seenRecently, revalidation.changes]);

  const reviewChanges = useMemo(() => revalidation.changes.filter((c) => c.kind !== "quoteUnavailable"), [revalidation.changes]);
  const quoteOutage = useMemo(() => {
    const methods = new Set<PaymentMethod>();
    for (const c of revalidation.changes) if (c.kind === "quoteUnavailable") methods.add(c.method);
    for (const r of partition?.refused ?? []) if (r.code === "quoteUnavailable") methods.add(r.method ?? "credits");
    return PAYMENT_METHODS.filter((m) => methods.has(m));
  }, [revalidation.changes, partition]);

  const changesByLine = useMemo(() => {
    const out: Record<string, LineChange[]> = {};
    for (const c of revalidation.changes) (out[c.lineId] ??= []).push(c);
    return out;
  }, [revalidation.changes]);

  const [results, setResults] = useState<Record<string, GroupResult>>({});
  const [running, setRunning] = useState(false);
  const [topUp, setTopUp] = useState<{ shortCents: UsdCents } | null>(null);
  const [approval, setApproval] = useState<PendingApproval | null>(null);
  const [settlementIssues, setSettlementIssues] = useState<CheckoutView["settlementIssues"]>(null);
  const guard = useRef(createSpendGuard());

  const provider = useMemo(() => wallet.host?.provider?.() ?? null, [wallet.host]);
  // One token per confirmation: revoked on the first change of what was reviewed, and when the checkout goes.
  const attempts = useReviewAttempts(!!opts.changed);
  // What the current confirmation reviewed: each line it pays (its quantity, method, quote and whether the cart still
  // sells it so), the buyer and the wallet account that signs. The first material change to a line whose group hasn't
  // been sent yet, or to the buyer or that wallet account, ends its token for good, even if the change is undone. Lines
  // of groups already sent are not the review's any more: they are followed to the end, and the checkout removes them
  // itself once bought.
  const reviewedCart = useRef<ReviewedCart | null>(null);
  const endReview = useCallback(() => {
    reviewedCart.current = null;
    attempts.end();
  }, [attempts]);
  const walletKind = wallet.host?.walletKind ?? null;

  // A MANA group this buyer can't pay. A web3 wallet pays any. Otherwise every line must offer it MANA without asking
  // for a wallet: a web2 account holding MANA on a Polygon line the relay takes does (a credits-eligible mint, a resale,
  // a bundle); one holding none is shown no MANA; a line settling with gas (Ethereum, a legacy order, a rental) asks for
  // a wallet whatever the account holds.
  const needsWallet = useCallback(
    (g: CartGroup) =>
      session.kind !== "web3" &&
      g.key.method === "mana" &&
      !g.lineIds.every((id) => views[id]?.options.some((o) => o.method === "mana" && o.state.kind !== "walletRequired")),
    [session.kind, views],
  );
  const walletNeededKeys = useMemo(() => (partition?.groups ?? []).filter(needsWallet).map((g) => g.keyId), [partition, needsWallet]);

  // A MANA group a web2 account may pay but not now: its in-app signer pays MANA only through the relay, from a balance
  // read that covers the group. Until then the group waits with the reason, and neither a confirmation nor a resume opens
  // its approval (a web3 wallet's own balance and send are its wallet's to judge).
  // The balance covers the MANA groups together, since one sale spends what the next would count on: a web2 account pays
  // MANA on the one chain the relay serves, so its groups' totals add up against that one balance.
  // A line the checkout already sent or confirmed spends nothing more, and is never bought again, whatever method it is on
  // now (a reload can find it still in the cart, and a method change gives it another settlement key).
  const sentLineIds = useMemo(() => sentLines(checkout), [checkout]);
  // What a fresh confirmation can buy: the cart's lines less those.
  const buyPartition = useMemo(() => {
    const open = lines.filter((l) => !sentLineIds.has(l.id));
    if (open.length === lines.length) return partition;
    if (open.length === 0) return null;
    return priceCart(open);
  }, [lines, sentLineIds, partition, priceCart]);
  // What a resume sends: each unfinished group of the interrupted checkout, built from its own stored lines on its stored
  // method and taken only while it prices to the same settlement key; a line added since stays out of it.
  const storedGroups = useCallback(
    (taken: (status: GroupProgress["status"]) => boolean) => {
      const out: CartGroup[] = [];
      for (const stored of checkout?.groups ?? []) {
        if (!taken(stored.status)) continue;
        const own = lines.filter((l) => stored.lineIds.includes(l.id));
        if (own.length === 0) continue;
        const priced = priceCart(own.map((line) => ({ ...line, method: stored.key.method })));
        const group = priced.groups.find((g) => g.keyId === stored.keyId);
        if (group && priced.refused.length === 0 && priced.groups.length === 1) out.push(group);
      }
      return out;
    },
    [checkout, lines, priceCart],
  );
  const resumeGroups = useMemo(
    () => storedGroups((status) => status !== "confirmed" && status !== "submitted" && status !== "pending"),
    [storedGroups],
  );
  // The groups in flight, as their stored lines on their stored method: what a check follows, and what it receipts.
  const inFlightGroups = useMemo(() => storedGroups((status) => status === "submitted" || status === "pending"), [storedGroups]);
  // MANA a sale in flight is about to spend, which the balance read may not show yet. A sale mined but not yet marked
  // confirmed may already show in the read and be counted twice: that holds a resume a moment longer, never pays one the
  // balance can't cover, and clears once the watch marks it confirmed.
  const inFlightMana = useMemo(
    () => inFlightGroups.reduce((sum, g) => sum + (g.total.method === "mana" ? g.total.amount : 0n), 0n),
    [inFlightGroups],
  );
  // Whether a web2 account's balance covers these MANA groups together (the relay on, the balance read).
  const manaCovers = useCallback(
    (groups: CartGroup[]) => {
      const total = groups.reduce((sum, g) => sum + (g.total.method === "mana" ? g.total.amount : 0n), 0n);
      if (groups.length === 0) return true;
      return relayed && shownMana !== null && groups.every((g) => g.total.method === "mana") && shownMana - inFlightMana >= total;
    },
    [relayed, shownMana, inFlightMana],
  );
  const manaGroups = useMemo(() => (buyPartition?.groups ?? []).filter((g) => g.key.method === "mana" && !needsWallet(g)), [buyPartition, needsWallet]);
  // A fresh confirmation pays every MANA group not yet sent.
  const manaHeldKeys = useMemo(
    () => (session.kind === "web3" || manaCovers(manaGroups) ? [] : manaGroups.map((g) => g.keyId)),
    [session.kind, manaGroups, manaCovers],
  );
  // A resume sends only the interrupted checkout's unfinished groups: its MANA is counted on those alone.
  const resumeManaCovered = useMemo(
    () => session.kind === "web3" || manaCovers(resumeGroups.filter((g) => g.key.method === "mana" && !needsWallet(g))),
    [session.kind, resumeGroups, needsWallet, manaCovers],
  );

  const blocks = useMemo(() => {
    const out: Blocker[] = [];
    const add = (kind: BlockerKind, text: string) => out.push({ kind, text });
    if (allLines.length === 0) return out;
    if (session.kind === "signedOut") add("signIn", "Sign in to check out.");
    if (offMarket.length > 0) add("offMarket", OFF_MARKET);
    if (wallet.accountMismatch) add("accountMismatch", "Your wallet switched to another account. Sign in again with it, or switch your wallet back.");
    if (review.kind === "outage") add("outage", "Prices can't be checked right now, so nothing can be bought. Try again in a moment.");
    if (review.kind === "checking" || heldBack.length > offMarket.length) add("checking", CHECKING);
    if (reviewChanges.some((c) => c.kind === "priceChanged")) add("priceChanged", "Prices changed since you added these items. Accept the new prices to continue.");
    if (reviewChanges.some((c) => c.kind !== "priceChanged")) add("itemsChanged", "Some items changed since you added them. See the note on each item.");
    for (const method of quoteOutage) add("quoteOutage", outageText(method, null));
    const refused = refusals.filter((r) => r.code !== "quoteUnavailable" && r.code !== "offerUnavailable");
    if (refused.some((r) => r.code === "methodNotAllowed" && r.allowed.length > 0)) add("methodNotAllowed", "Some items can't be paid the way they're set. Choose how to pay for them.");
    if (refused.some((r) => r.code !== "methodNotAllowed" || r.allowed.length === 0)) add("refused", "Some items can't be bought as they are. See the note on each item.");
    if (partition?.creditsShort) add("creditsShort", CREDITS_SHORT);
    if (manaHeldKeys.length > 0 && !manaReading) {
      if (!relayed) add("manaHeld", "Paying in MANA isn't available for your account right now. Pay these items another way, or remove them.");
      else if (shownMana === null) add("manaHeld", "Your MANA balance couldn't be read, so nothing paid in MANA can start. Try again in a moment.");
      else add("manaHeld", "Your MANA balance doesn't cover the items paid in MANA.");
    }
    if (session.kind !== "signedOut" && !provider) {
      add("reconnect", session.kind === "web3" ? "Connect your wallet again to sign the purchase." : "Your sign-in can't confirm purchases right now. Sign in again to continue.");
    }
    if (inProgress(checkout) && checkout!.groups.some((g) => g.status === "submitted" || g.status === "pending")) {
      add("inFlight", IN_FLIGHT);
    }
    if (running) add("running", RUNNING);
    return out;
  }, [allLines.length, offMarket.length, heldBack.length, session.kind, wallet.accountMismatch, review.kind, reviewChanges, quoteOutage, refusals, partition, manaHeldKeys, manaReading, relayed, shownMana, provider, checkout, running]);
  const blockers = useMemo(() => blocks.map((b) => b.text), [blocks]);

  // What a fresh confirmation buys: the groups of the lines not yet sent (buyPartition) this buyer can pay now.
  const payableGroups = useMemo(
    () => (buyPartition?.groups ?? []).filter((g) => !needsWallet(g) && !manaHeldKeys.includes(g.keyId)),
    [buyPartition, needsWallet, manaHeldKeys],
  );
  // What a resume sends: the interrupted checkout's own unfinished groups this buyer can pay, its MANA counted on those alone.
  const resumableGroups = useMemo(
    () => resumeGroups.filter((g) => !needsWallet(g) && (g.key.method !== "mana" || resumeManaCovered)),
    [resumeGroups, needsWallet, resumeManaCovered],
  );
  const canConfirm = blockers.length === 0 && payableGroups.length > 0;
  const canResume =
    review.kind === "current" &&
    !wallet.accountMismatch &&
    blocks.every((b) => b.kind === "inFlight" || b.kind === "running" || (b.kind === "manaHeld" && resumeManaCovered)) &&
    resumableGroups.length > 0;

  // A confirmation's run signs its purchases only as the buyer confirmed them (`intent`, from what the review showed).
  const railContext = useCallback((review: ReviewToken, intent?: PurchaseIntent): RailContext | null => {
    if (!account || !provider) return null;
    return {
      buyer: account,
      provider: intent ? intentProvider(provider, confirmIntent(intent), () => review.live()) : provider,
      reader: services.reader,
      client: services.client,
      walletKind,
      relayerUrl: services.relayerUrl,
      fetchImpl: services.fetchImpl,
      gasless: services.gasless,
      wait: services.wait,
      review,
    };
  }, [account, provider, services, walletKind]);

  // The approval step for the run of `ctx`: its grant reads that run's token, before the wallet is asked and once it signed.
  const requestApproval = useCallback(
    (request: ApprovalRequest, ctx: RailContext) =>
      new Promise<boolean>((resolve) => {
        setApproval({
          request,
          grant: async (onLeg, onCleared) => {
            const auth = request.auth as ShopAuthorization;
            // The run's token: signed or handed over after the purchase stopped being the caller's, it is neither recorded nor sent.
            const from = { provider: ctx.provider, account: ctx.buyer, walletKind: ctx.walletKind, reader: ctx.reader, review: ctx.review };
            // Off the relay's chain the wallet grants exactly what the sale can pull, never in full.
            if (request.direct) return grantDirect({ ...from, auth, cap: request.requiredWei, wait: ctx.wait, onLeg, onCleared });
            await setAuthorization({ ...from, auth, active: true, relayerUrl: ctx.relayerUrl, fetchImpl: ctx.fetchImpl });
          },
          resolve: (granted) => {
            setApproval(null);
            resolve(granted);
          },
        });
      }),
    [],
  );

  /** What a run needs, for the confirmation `review` (a read that starts nothing takes `NO_REVIEW`). A web2 account's
   *  in-app signer would sign a MANA allowance unasked, so it gets the Authorize step a wallet does, as in-world. */
  const web2 = session.kind === "web2";
  const deps = useCallback(
    (review: ReviewToken, intent?: PurchaseIntent): CheckoutDeps | null => {
      const ctx = railContext(review, intent);
      return ctx ? { ctx, store: services.cart, requestApproval: (request) => requestApproval(request, ctx), guard: guard.current, approvalStepAlways: web2 } : null;
    },
    [railContext, services.cart, requestApproval, web2],
  );

  const settle = useCallback(
    async (groups: CartGroup[]): Promise<Map<string, ResolvedLine> | null> => {
      const ids = new Set(groups.flatMap((g) => g.lineIds));
      const priced = lines.filter((l) => ids.has(l.id)).map((line) => ({ line, offer: offers[line.id] ?? null }));
      const res = await reviewCart(priced, session, account!, services.resolvers);
      const issues = { unavailable: res.unavailable, own: res.own, stale: res.stale, unsupported: res.unsupported, noPrice: res.noPrice };
      setSettlementIssues(Object.values(issues).some((v) => v.length > 0) ? issues : null);
      if (res.stale.length > 0 || res.unavailable.length > 0) revalidation.revalidate();
      return new Map(res.buyable.map((r) => [r.line.id, r]));
    },
    [lines, offers, session, account, services.resolvers, revalidation],
  );

  // What this checkout bought so far, receipted when it ends: a group confirmed in an earlier run of it included.
  const receipted = useRef<PurchasedLine[]>([]);
  const finish = useCallback(
    (groups: CartGroup[], next: Record<string, GroupResult>, resolved: Map<string, ResolvedLine>) => {
      // Every group this run reports confirmed: the ones it ran, and the stored ones it watched or found already done,
      // which need not price any more (a resale since sold, a MANA option now hidden). When the checkout ends here (every
      // stored group confirmed), every confirmed group of it is receipted, whichever run confirmed it, so no line of it
      // stays in the cart once the record that keeps it from a second purchase is gone. A stored group bought exactly
      // the lines it stored, whatever the cart holds now: a line added since on the same settlement key wasn't in the
      // sale, and a line since moved to another method was.
      const stored = services.cart.getSnapshot().checkout;
      const inCart = services.cart.getSnapshot().lines;
      const ran = new Map(groups.map((g) => [g.keyId, g]));
      const allDone = !!stored && stored.groups.length > 0 && stored.groups.every((g) => g.status === "confirmed");
      const results: Record<string, GroupResult> = { ...next };
      if (allDone) for (const g of stored.groups) results[g.keyId] ??= { status: "confirmed", txHash: g.txHash };
      const confirmedKeys = Object.keys(results).filter((keyId) => results[keyId]?.status === "confirmed");
      if (confirmedKeys.length > 0) invalidateAfterPurchase(qc);
      const purchased: PurchasedLine[] = confirmedKeys.flatMap((keyId) => {
        const g = ran.get(keyId);
        const own = stored?.groups.find((s) => s.keyId === keyId);
        const method = own?.key.method ?? g?.key.method;
        if (!method) return [];
        return (own?.lineIds ?? g?.lineIds ?? []).flatMap((id) => {
          const r = resolved.get(id);
          const line = r?.line ?? inCart.find((l) => l.id === id);
          if (!line) return [];
          const i = g ? g.lineIds.indexOf(id) : -1;
          const quantity = r?.quantity ?? line.quantity;
          // a group watched or recovered rather than run here has no quote of this run: the offer's, as last read
          const offer = offers[id];
          const quote = r?.quote ?? (g && i >= 0 ? g.quotes[i] : undefined) ?? (offer ? offerQuote(offer, method) : null);
          const credits = method === "credits" && quote?.method === "credits" ? creditsCeil(quote.quoted) * quantity : undefined;
          const { creator, category, urn } = line.display;
          const itemId = line.asset.token.kind === "item" ? line.asset.token.itemId : undefined;
          return [{ lineId: id, name: line.display.name, thumbnail: line.display.thumbnail, href: line.display.href, quantity, method, keyId, creator, category, urn, contractAddress: line.asset.contract, itemId, credits }];
        });
      });
      // lines leave the cart as their group confirms; their receipt waits for the checkout's end
      receipted.current = [...receipted.current.filter((p) => !purchased.some((q) => q.lineId === p.lineId)), ...purchased];
      services.cart.removeLines(purchased.map((p) => p.lineId));
      if (allDone) {
        services.cart.replaceCheckout(null);
        const settled = confirmedKeys.flatMap((keyId) => {
          const key = stored.groups.find((s) => s.keyId === keyId)?.key ?? ran.get(keyId)?.key;
          return key ? [{ keyId, key }] : [];
        });
        const receipt = receipted.current;
        receipted.current = [];
        opts.onComplete?.(receipt, results, settled);
      }
    },
    [qc, services.cart, opts, offers],
  );

  /** What the buyer confirms of `groups`: each line as the review shows it, with the offer it is shown at. */
  const intentOf = useCallback(
    (groups: CartGroup[]): PurchaseIntent | undefined => {
      if (!account) return undefined;
      const byId = new Map(lines.map((l) => [l.id, l]));
      const reviewed = groups.map((g) => ({
        key: g.key,
        priced: g.lineIds.flatMap((id) => {
          const line = byId.get(id);
          return line ? [{ line, offer: offers[id] ?? null }] : [];
        }),
      }));
      return purchaseIntent(account, settlementChainId(), reviewed);
    },
    [account, lines, offers],
  );

  /** The review of the groups `groups` as they stand now, for this buyer and wallet. */
  const reviewOf = useCallback(
    (groups: CartGroup[]): ReviewedCart => {
      const buyer = (account ?? "").toLowerCase();
      const entries = groups.flatMap((g) =>
        g.lineIds.map((id) => {
          const line = lines.find((l) => l.id === id);
          return [id, { cart: cartTermsOf(line), priced: pricedTermsOf(line, offers[id], g.key.method, session), method: g.key.method }] as const;
        }),
      );
      return { buyer, wallet: session.kind === "web3" ? buyer : null, lines: new Map(entries) };
    },
    [account, session, lines, offers],
  );
  // Each write to the cart, as it happens: a reviewed line of an unsent group that goes, or takes another quantity or
  // method, ends the review at that write, so a change undone before the page renders again still ends it.
  useLayoutEffect(
    () =>
      services.cart.subscribe(() => {
        const reviewed = reviewedCart.current;
        if (!reviewed) return;
        const s = services.cart.getSnapshot();
        const sent = sentLines(s.checkout);
        const now = new Map(s.lines.map((l) => [l.id, l]));
        if ([...reviewed.lines].some(([id, r]) => !sent.has(id) && cartTermsOf(now.get(id)) !== r.cart)) endReview();
      }),
    [services.cart, endReview],
  );
  // The wallet's own events, as they come: a switch away from the account that signs (even one switched back before the
  // page renders), an empty account list or the provider's `disconnect` (even one followed by a reconnect) ends a web3
  // review at once.
  useLayoutEffect(
    () =>
      subscribeWallet(provider, {
        onAccountsChanged: (next) => {
          const reviewed = reviewedCart.current;
          if (reviewed?.wallet && next !== reviewed.wallet) endReview();
        },
        // Older MetaMask's reconnect (1013) keeps the account: a real account change still ends the review.
        onDisconnect: (code) => {
          if (code !== TRANSIENT_DISCONNECT_CODE && reviewedCart.current?.wallet) endReview();
        },
      }),
    [provider, endReview],
  );
  // And as the page commits, so a wallet answering right after a change already finds the token ended: another buyer, a
  // wallet on another account or gone, or a line whose quote or eligibility moved (a fresh price check).
  useLayoutEffect(() => {
    const reviewed = reviewedCart.current;
    if (!reviewed) return;
    const sent = sentLines(checkout);
    const now = new Map(allLines.map((l) => [l.id, l]));
    const walletAccount = wallet.walletAccount?.toLowerCase() ?? null;
    const walletMoved = reviewed.wallet !== null && (!provider || wallet.accountMismatch || (walletAccount !== null && walletAccount !== reviewed.wallet));
    const moved =
      (account ?? "").toLowerCase() !== reviewed.buyer ||
      walletMoved ||
      [...reviewed.lines].some(([id, r]) => !sent.has(id) && pricedTermsOf(now.get(id), offers[id], r.method, session) !== r.priced);
    if (moved) endReview();
  }, [allLines, checkout, offers, account, session, provider, wallet.accountMismatch, wallet.walletAccount, endReview]);

  // One checkout at a time: two callers in one effect flush both see `running` false, so the lock is a ref.
  const confirming = useRef(false);
  const confirm = useCallback(async () => {
    if (!account) {
      stashResumeIntent({ type: "cart-checkout" });
      wallet.host?.onSignIn?.();
      return;
    }
    if (!canConfirm || !partition || confirming.current) return;
    // This confirmation's token: what it starts goes no further once the review it was given for ends. What it signs is
    // what the buyer confirmed here.
    const d = deps(attempts.begin(), intentOf(payableGroups));
    if (!d) return;
    reviewedCart.current = reviewOf(payableGroups);
    confirming.current = true;
    setRunning(true);
    setTopUp(null);
    try {
      const resolved = await settle(payableGroups);
      if (!resolved) return;
      const runnable = payableGroups.filter((g) => g.lineIds.every((id) => resolved.has(id)));
      narrowReview(reviewedCart.current, runnable);
      if (runnable.length === 0) return;
      let existing = services.cart.getSnapshot().checkout;
      if (existing && inProgress(existing)) existing = await releaseAuthorizing(d, existing);
      if (!existing || !inProgress(existing)) services.cart.startCheckout(runnable);
      else {
        const keep = existing.groups.filter((g) => g.status === "confirmed" || g.status === "submitted" || g.status === "pending");
        const fresh = runnable.filter((g) => !keep.some((k) => k.keyId === g.keyId));
        const started = services.cart.startCheckout(fresh);
        services.cart.replaceCheckout({ ...started, groups: [...keep, ...started.groups] });
      }
      // One group at a time, none while another is in flight (runGroups).
      const next = await runGroups(d, runnable, resolved, (group, result) => {
        setResults((prev) => ({ ...prev, [group.keyId]: result }));
        if (result.status === "failed" && result.topUp) {
          const short = Math.max(0, result.topUp.requiredCents - result.topUp.balanceCents);
          setTopUp({ shortCents: short as UsdCents });
        }
      });
      finish(runnable, next, resolved);
    } finally {
      reviewedCart.current = null;
      confirming.current = false;
      setRunning(false);
    }
  }, [account, canConfirm, partition, deps, settle, payableGroups, services.cart, finish, wallet.host, reviewOf, intentOf]);

  /** Follows the groups in flight, and starts nothing. */
  const watchInFlight = useCallback(
    async (state: PurchaseState, d: CheckoutDeps) => {
      const out: Record<string, GroupResult> = {};
      for (const g of state.groups) if (g.status === "submitted" || g.status === "pending") out[g.keyId] = await watchGroup(d, g);
      setResults((prev) => ({ ...prev, ...out }));
      finish(inFlightGroups, out, new Map());
    },
    [inFlightGroups, finish],
  );

  /**
   * CHECK AGAIN, while a group is in flight: a status check, never a purchase. A group that waited on the one in
   * flight starts only from the buyer's own Resume or Confirm, even when this check sees the one in flight settle.
   */
  const checkAgain = useCallback(async () => {
    const state = services.cart.getSnapshot().checkout;
    const d = deps(NO_REVIEW);
    if (!state || !d) return;
    setRunning(true);
    try {
      await watchInFlight(state, d);
    } finally {
      setRunning(false);
    }
  }, [services.cart, deps, watchInFlight]);

  const resume = useCallback(async () => {
    const state = services.cart.getSnapshot().checkout;
    // The buyer's Resume is a confirmation of its own: a new token, for the unfinished groups it shows.
    const d = deps(attempts.begin(), intentOf(resumableGroups));
    if (!state || !d) return;
    setRunning(true);
    try {
      if (!canResume) {
        await watchInFlight(state, d);
        return;
      }
      // Only the unfinished groups this buyer can pay (resumableGroups).
      const groups = resumableGroups;
      reviewedCart.current = reviewOf(groups);
      const resolved = groups.length ? ((await settle(groups)) ?? new Map<string, ResolvedLine>()) : new Map<string, ResolvedLine>();
      // A group with a line settlement left out doesn't run (runGroup skips it), so the review keeps only those that do.
      narrowReview(reviewedCart.current, groups.filter((g) => g.lineIds.every((id) => resolved.has(id))));
      const out = await resumeCheckout(d, state, groups, resolved);
      setResults((prev) => ({ ...prev, ...out }));
      finish(groups, out, resolved);
    } finally {
      reviewedCart.current = null;
      setRunning(false);
    }
  }, [services.cart, deps, resumableGroups, settle, finish, canResume, watchInFlight, reviewOf, intentOf]);

  const discardCheckout = useCallback(async () => {
    const state = services.cart.getSnapshot().checkout;
    if (!state || state.groups.some((g) => g.status === "submitted" || g.status === "pending")) return;
    const salts = state.groups.filter((g) => g.status === "authorizing").flatMap((g) => g.creditIds);
    if (salts.length) await cancelUsdIntents(salts, services.client).catch(() => 0);
    // what it already bought goes with the record that keeps it from a second purchase
    services.cart.removeLines(state.groups.filter((g) => g.status === "confirmed").flatMap((g) => g.lineIds));
    receipted.current = [];
    services.cart.replaceCheckout(null);
    setResults({});
  }, [services.cart, services.client]);

  const watched = useRef(new Set<string>());
  const runningNow = useRef(running);
  runningNow.current = running;
  useEffect(() => {
    // Following what was sent starts nothing.
    const d = deps(NO_REVIEW);
    if (!checkout || !d) return;
    for (const g of checkout.groups) {
      if ((g.status !== "submitted" && g.status !== "pending") || watched.current.has(`${g.keyId}:${g.attempts}`)) continue;
      watched.current.add(`${g.keyId}:${g.attempts}`);
      void watchGroup(d, g).then((r) => {
        setResults((prev) => ({ ...prev, [g.keyId]: r }));
        if (r.status !== "confirmed") return;
        if (runningNow.current) {
          // a run is under way: its own finish receipts the group, from the stored record, and removes its lines
          invalidateAfterPurchase(qc);
        } else {
          // nothing running: this confirmation is the run's end, receipted, and the checkout's if it was the last
          finish([], { [g.keyId]: r }, new Map());
        }
      });
    }
  }, [checkout, deps, services.cart, qc, finish]);

  const [autoConfirm, setAutoConfirm] = useState(!!opts.autoConfirm);
  const claimsCartResume = opts.claimsCartResume !== false;
  useEffect(() => {
    // The cart's hand-off (a sign-in or a top-up taken from the cart) belongs to the cart's checkout alone: a
    // checkout of its own, as Buy now's, would otherwise consume it and pay a basket the cart never confirmed.
    if (!account || !claimsCartResume) return;
    let flagged = false;
    try {
      flagged = sessionStorage.getItem(RESUME_CART_KEY) !== null;
      if (flagged) sessionStorage.removeItem(RESUME_CART_KEY);
    } catch {
      flagged = false;
    }
    if (takeResumeIntent("cart-checkout") || flagged) setAutoConfirm(true);
  }, [account, claimsCartResume]);
  // A checkout whose every group is confirmed, found with its lines still in the cart (a reload between the last
  // confirmation and the lines' removal): the purchase is done, so it finishes as a run does, its lines receipted and
  // removed and the checkout ended. Nothing of it is bought again (payableGroups leaves sent groups out meanwhile).
  useEffect(() => {
    if (!checkout || running || checkout.groups.some((g) => g.status !== "confirmed")) return;
    const bought = checkout.groups.flatMap((g) => g.lineIds);
    if (!allLines.some((l) => bought.includes(l.id))) {
      services.cart.replaceCheckout(null);
      return;
    }
    const done: Record<string, GroupResult> = Object.fromEntries(checkout.groups.map((g) => [g.keyId, { status: "confirmed", txHash: g.txHash }]));
    finish([], done, new Map());
  }, [checkout, running, allLines, services.cart, finish]);
  useEffect(() => {
    if (autoConfirm && canConfirm && !running) {
      setAutoConfirm(false);
      void confirm();
    }
  }, [autoConfirm, canConfirm, running, confirm]);

  return {
    wallet,
    session,
    account,
    lines: allLines,
    offMarket,
    heldBack,
    offers,
    views,
    partition,
    refusedByLine,
    review,
    changesByLine,
    reviewChanges,
    quoteOutage,
    balance,
    balanceError: balanceQuery.isError,
    pricedFor: revalidation.pricedFor,
    manaBalance,
    railManaBalance: shownMana,
    checkout,
    summary: checkout ? checkoutSummary(checkout) : null,
    results,
    settlementIssues,
    topUp: topUp ?? (partition?.creditsShort ? { shortCents: partition.creditsShort } : null),
    approval,
    running,
    blockers,
    blocks,
    canConfirm,
    canResume,
    walletNeededKeys,
    setMethod: (lineId, method) => services.cart.setMethod(lineId, method),
    setQuantity: (lineId, quantity) => {
      const available = offers[lineId]?.available ?? null;
      services.cart.setQuantity(lineId, quantity, available);
    },
    remove: (lineId) => services.cart.remove(lineId),
    clear: () => services.cart.clear(),
    revalidate: revalidation.revalidate,
    acceptChanges: revalidation.accept,
    confirm,
    holdAutoConfirm: () => setAutoConfirm(false),
    resume,
    checkAgain,
    discardCheckout,
    dismissTopUp: () => setTopUp(null),
    bindTopUp: bindTopUpReturn,
    stashForTopUp: () => {
      stashTopUpReturn("/shop/cart");
      try {
        sessionStorage.setItem(RESUME_CART_KEY, "1");
      } catch {
      }
    },
  };
}
