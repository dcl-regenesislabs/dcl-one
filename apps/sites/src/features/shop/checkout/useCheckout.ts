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
import { offerQuote, type CartLine, type PurchaseOffer, type PurchaseState } from "@shop/model/purchase";
import { PAYMENT_METHODS, type Eligibility, type PaymentMethod, type Session } from "@shop/model/settlement";
import { outageText } from "@shop/payment/copy";
import { presentPayment, presentUnpriced, type PaymentPresentation } from "@shop/payment/present";
import { ruleFor } from "@shop/payment/rule";
import { assetKindOf } from "@shop/discovery/cardPrice";
import { subscribeWallet, TRANSIENT_DISCONNECT_CODE } from "@web-core/auth/wallet-events";
import { cancelUsdIntents, type UsdBalance } from "@shop/credits/credits";
import { useBalance, useManaBalance } from "../credits/hooks";
import { bindTopUpReturn, stashTopUpReturn } from "../credits/returns";
import { settlementChainId } from "@/data/lib/shop/checkout/chain/config";
import { stashResumeIntent, takeResumeIntent } from "@web-core/shop-auth-return";
import { invalidateAfterPurchase } from "@shop/checkout/lib/after-purchase";
import { setAuthorization, type ShopAuthorization } from "@dcl/one-ui/apps/shop/checkout/lib/authorizations";
import { RESUME_CART_KEY, reviewCart, type CartReview, type ResolvedLine } from "@dcl/one-ui/apps/shop/checkout/purchase/cart";
import { releaseAuthorizing, resumeCheckout, runGroups, watchGroup, type ApprovalRequest, type CheckoutDeps, type GroupResult } from "@dcl/one-ui/apps/shop/checkout/purchase/executor";
import type { RailContext } from "@dcl/one-ui/apps/shop/checkout/purchase/rail";
import { createSpendGuard } from "@shop/checkout/purchase/spend-guard";
import { useShopServices } from "./services";
import { cartOfferFetcher, useOfferSource } from "../detail/offers";
import { useCreditsManaSplit } from "@dcl/one-ui/apps/shop/flags";
import { needsMarketplace } from "@shop/market/access-rule";
import { useMarketplaceAccess } from "@dcl/one-ui/apps/shop/capabilities";
import type { ManaWei, UsdCents } from "@shop/model/money";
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
  const refusal = partitionCart([{ line: { ...line, method }, offer: offer ?? null }], session).refused[0]?.code ?? "sellable";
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

export type PendingApproval = { request: ApprovalRequest; grant(): Promise<void>; resolve(granted: boolean): void };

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
  return ruleFor({ asset: line.asset, kind, sale, bundle: false, settlement: [] }, session);
}

function inProgress(state: PurchaseState | null): boolean {
  return !!state && state.groups.some((g) => g.status !== "confirmed");
}

export function useCheckout(
  opts: {
    onComplete?(purchased: PurchasedLine[], results: Record<string, GroupResult>, groups: CartGroup[]): void;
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
  const access = useMarketplaceAccess();
  const heldBack = useMemo(() => (access === "on" ? [] : allLines.filter(needsMarketplace).map((l) => l.id)), [allLines, access]);
  const offMarket = access === "off" ? heldBack : NONE;
  const lines = useMemo(() => (heldBack.length ? allLines.filter((l) => !heldBack.includes(l.id)) : allLines), [allLines, heldBack]);

  const balanceQuery = useBalance(account);
  const manaQuery = useManaBalance(session.kind === "web3" ? account : null, settlementChainId());
  const balance = balanceQuery.data;
  const manaBalance = manaQuery.data ?? null;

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

  const unpriced = !fetchOffers || revalidation.status === "failed";
  // Credits and MANA together, as this render holds the rollout: the MANA option's split and the cart's note about it.
  const split = useCreditsManaSplit();
  const views = useMemo(() => {
    const out: Record<string, PaymentPresentation | null> = {};
    for (const line of lines) {
      const offer = offers[line.id];
      out[line.id] = offer
        ? presentPayment(offer, session, { creditsBalance: balance?.balanceCents ?? null, manaBalance: manaBalance as ManaWei | null, split, report: () => {} })
        : unpriced
          ? presentUnpriced(lineRule(line, session))
          : null;
    }
    return out;
  }, [lines, offers, session, balance?.balanceCents, manaBalance, unpriced, split]);

  const partition = useMemo(() => {
    if (lines.length === 0) return null;
    return partitionCart(
      lines.map((line) => ({ line, offer: offers[line.id] ?? null })),
      session,
      { creditsBalance: balance?.balanceCents ?? null, manaBalance: manaBalance as ManaWei | null, report: () => {} },
    );
  }, [lines, offers, session, balance?.balanceCents, manaBalance]);

  const refusedByLine = useMemo(() => Object.fromEntries((partition?.refused ?? []).map((r) => [r.lineId, r])), [partition]);

  const review: ReviewState = useMemo(() => {
    if (allLines.length === 0) return { kind: "empty" };
    if (lines.length === 0) return { kind: "current" };
    if (!fetchOffers) return { kind: "outage", reason: "no-quote-route" };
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
  }, [allLines.length, lines.length, fetchOffers, revalidation.status, revalidation.seenRecently, revalidation.changes]);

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

  const walletNeededKeys = useMemo(
    () => (session.kind === "web3" ? [] : (partition?.groups ?? []).filter((g) => g.key.method === "mana").map((g) => g.keyId)),
    [partition, session.kind],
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
    const refused = partition?.refused.filter((r) => r.code !== "quoteUnavailable" && r.code !== "offerUnavailable") ?? [];
    if (refused.some((r) => r.code === "methodNotAllowed" && r.allowed.length > 0)) add("methodNotAllowed", "Some items can't be paid the way they're set. Choose how to pay for them.");
    if (refused.some((r) => r.code !== "methodNotAllowed" || r.allowed.length === 0)) add("refused", "Some items can't be bought as they are. See the note on each item.");
    if (partition?.creditsShort) add("creditsShort", CREDITS_SHORT);
    if (session.kind !== "signedOut" && !provider) {
      add("reconnect", session.kind === "web3" ? "Connect your wallet again to sign the purchase." : "Your sign-in can't confirm purchases right now. Sign in again to continue.");
    }
    if (inProgress(checkout) && checkout!.groups.some((g) => g.status === "submitted" || g.status === "pending")) {
      add("inFlight", IN_FLIGHT);
    }
    if (running) add("running", RUNNING);
    return out;
  }, [allLines.length, offMarket.length, heldBack.length, session.kind, wallet.accountMismatch, review.kind, reviewChanges, quoteOutage, partition, provider, checkout, running]);
  const blockers = useMemo(() => blocks.map((b) => b.text), [blocks]);

  const payableGroups = useMemo(() => (partition?.groups ?? []).filter((g) => !walletNeededKeys.includes(g.keyId)), [partition, walletNeededKeys]);
  const canConfirm = blockers.length === 0 && payableGroups.length > 0;
  const canResume =
    review.kind === "current" && !wallet.accountMismatch && blocks.every((b) => b.kind === "inFlight" || b.kind === "running") && payableGroups.length > 0;

  const railContext = useCallback((review: ReviewToken): RailContext | null => {
    if (!account || !provider) return null;
    return {
      buyer: account,
      provider,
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
          grant: async () => {
            await setAuthorization({
              auth: request.auth as ShopAuthorization,
              active: true,
              provider: ctx.provider,
              account: ctx.buyer,
              walletKind: ctx.walletKind,
              reader: ctx.reader,
              relayerUrl: ctx.relayerUrl,
              fetchImpl: ctx.fetchImpl,
              // Signed after the purchase stopped being the caller's: neither recorded nor sent.
              review: ctx.review,
            });
          },
          resolve: (granted) => {
            setApproval(null);
            resolve(granted);
          },
        });
      }),
    [],
  );

  /** What a run needs, for the confirmation `review` (a read that starts nothing takes `NO_REVIEW`). */
  const deps = useCallback(
    (review: ReviewToken): CheckoutDeps | null => {
      const ctx = railContext(review);
      return ctx ? { ctx, store: services.cart, requestApproval: (request) => requestApproval(request, ctx), guard: guard.current } : null;
    },
    [railContext, services.cart, requestApproval],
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

  const finish = useCallback(
    (groups: CartGroup[], next: Record<string, GroupResult>, resolved: Map<string, ResolvedLine>) => {
      const confirmed = groups.filter((g) => next[g.keyId]?.status === "confirmed");
      if (confirmed.length > 0) invalidateAfterPurchase(qc);
      const purchased: PurchasedLine[] = confirmed.flatMap((g) =>
        g.lineIds.map((id, i) => {
          const r = resolved.get(id);
          const line = r?.line ?? lines.find((l) => l.id === id)!;
          const quantity = r?.quantity ?? line.quantity;
          const quote = r?.quote ?? g.quotes[i];
          const credits = g.key.method === "credits" && quote?.method === "credits" ? creditsCeil(quote.quoted) * quantity : undefined;
          const { creator, category, urn } = line.display;
          const itemId = line.asset.token.kind === "item" ? line.asset.token.itemId : undefined;
          return { lineId: id, name: line.display.name, thumbnail: line.display.thumbnail, href: line.display.href, quantity, method: g.key.method, keyId: g.keyId, creator, category, urn, contractAddress: line.asset.contract, itemId, credits };
        }),
      );
      services.cart.removeLines(purchased.map((p) => p.lineId));
      const state = services.cart.getSnapshot().checkout;
      const allDone = !!state && state.groups.every((g) => g.status === "confirmed");
      if (allDone) {
        services.cart.replaceCheckout(null);
        opts.onComplete?.(purchased, next, groups);
      }
    },
    [qc, lines, services.cart, opts],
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
    // This confirmation's token: what it starts goes no further once the review it was given for ends.
    const d = deps(attempts.begin());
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
  }, [account, canConfirm, partition, deps, settle, payableGroups, services.cart, finish, wallet.host, reviewOf]);

  /** Follows the groups in flight, and starts nothing. */
  const watchInFlight = useCallback(
    async (state: PurchaseState, d: CheckoutDeps) => {
      const out: Record<string, GroupResult> = {};
      for (const g of state.groups) if (g.status === "submitted" || g.status === "pending") out[g.keyId] = await watchGroup(d, g);
      setResults((prev) => ({ ...prev, ...out }));
      finish(partition?.groups ?? [], out, new Map());
    },
    [partition, finish],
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
    // The buyer's Resume is a confirmation of its own: a new token.
    const d = deps(attempts.begin());
    if (!state || !d) return;
    setRunning(true);
    try {
      if (!canResume) {
        await watchInFlight(state, d);
        return;
      }
      const unfinished = state.groups.filter((g) => g.status !== "confirmed" && g.status !== "submitted" && g.status !== "pending");
      const groups = (partition?.groups ?? []).filter((g) => unfinished.some((u) => u.keyId === g.keyId));
      reviewedCart.current = reviewOf(groups);
      const resolved = groups.length ? ((await settle(groups)) ?? new Map<string, ResolvedLine>()) : new Map<string, ResolvedLine>();
      // A group with a line settlement left out doesn't run (runGroup skips it), so the review keeps only those that do.
      narrowReview(reviewedCart.current, groups.filter((g) => g.lineIds.every((id) => resolved.has(id))));
      const out = await resumeCheckout(d, state, groups, resolved);
      setResults((prev) => ({ ...prev, ...out }));
      finish(partition?.groups ?? [], out, resolved);
    } finally {
      reviewedCart.current = null;
      setRunning(false);
    }
  }, [services.cart, deps, partition, settle, finish, canResume, watchInFlight, reviewOf]);

  const discardCheckout = useCallback(async () => {
    const state = services.cart.getSnapshot().checkout;
    if (!state || state.groups.some((g) => g.status === "submitted" || g.status === "pending")) return;
    const salts = state.groups.filter((g) => g.status === "authorizing").flatMap((g) => g.creditIds);
    if (salts.length) await cancelUsdIntents(salts, services.client).catch(() => 0);
    services.cart.replaceCheckout(null);
    setResults({});
  }, [services.cart, services.client]);

  const watched = useRef(new Set<string>());
  useEffect(() => {
    // Following what was sent starts nothing.
    const d = deps(NO_REVIEW);
    if (!checkout || !d) return;
    for (const g of checkout.groups) {
      if ((g.status !== "submitted" && g.status !== "pending") || watched.current.has(`${g.keyId}:${g.attempts}`)) continue;
      watched.current.add(`${g.keyId}:${g.attempts}`);
      void watchGroup(d, g).then((r) => {
        setResults((prev) => ({ ...prev, [g.keyId]: r }));
        if (r.status === "confirmed") {
          services.cart.removeLines(g.lineIds);
          invalidateAfterPurchase(qc);
        }
      });
    }
  }, [checkout, deps, services.cart, qc]);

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
