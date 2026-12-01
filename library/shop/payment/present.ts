// from: shop@94584a5c:app/src/lib/payment-options.ts
// How one purchase line's payment choices are PRESENTED. Upstream computed rails from balances alone
// and took no sale kind; here the server's PurchaseOffer decides which methods exist (SHOP.md payment
// table), balances only decide each option's state, and nothing ever moves a buyer to another method:
// short credits mean an explicit top-up, a credits outage keeps credits as the (unavailable) main
// action, and a restricted line never shows a credit price, a top-up or a credits+MANA option. A NAME
// registration, a USD-pegged listing or any line the server does not mark `splittable` never shows a credits+MANA
// option either: the credits node authorizes a Credits part only for terms that fix the MANA the sale moves.

import { assetKey } from "../model/asset";
import {
  chargeForQuote,
  creditsFloor,
  manaForRemainder,
  subCents,
  wholeCreditsFloor,
  type ManaWei,
  type UsdCents,
} from "../model/money";
import { offerQuote, type PurchaseOffer } from "../model/purchase";
import {
  CREDIT_REASONS,
  hasWallet,
  type Eligibility,
  type PaymentMethod,
  type Reason,
  type Session,
} from "../model/settlement";
import type { Quote, WalletGuidance } from "../model/payment";
import { identitySale, ruleFor } from "./rule";
import type { Inconsistency, InconsistencyCode, MixedPayment, OptionState, PaymentOptionView, PaymentPresentation } from "./presentation";

export type { Inconsistency, InconsistencyCode, MixedPayment, OptionState, PaymentOptionView, PaymentPresentation } from "./presentation";

// Tests of the split turn it on file-wide; nothing else may. Every render passes its own rollout (`PaymentContext.split`),
// so no request or page can turn it on for another.
let splitForTests = false;

/** Tests only: offers the split as if every render's rollout were on. Returns the undo. */
export function setSplitPaymentForTests(on: boolean): () => void {
  const previous = splitForTests;
  splitForTests = on;
  return () => {
    splitForTests = previous;
  };
}

export type PaymentContext = {
  /**
   * Whether Credits and MANA may pay one line together here (upstream's 'combined' rail: the MANA option's `mixed`): the
   * `dapps-shop-credits-mana-split` rollout as the render reading it holds the flags (discovery/lib/rolloutFlags.ts).
   * Offered only with it on AND an offer the node marks `splittable`; absent, it is off.
   */
  split?: boolean;
  /** The buyer's spendable credit balance, when known. */
  creditsBalance?: UsdCents | null;
  /** The connected wallet's MANA on the settlement chain, when known. */
  manaBalance?: ManaWei | null;
  report?: (issue: Inconsistency) => void;
};

let reporter: (issue: Inconsistency) => void = (issue) => {
  console.warn(`[shop/payment] ${issue.code} on ${issue.asset}: ${issue.detail}`);
};

/** Where inconsistent server answers are reported (monitoring); defaults to console.warn. */
export function setPaymentInconsistencyReporter(next: (issue: Inconsistency) => void): () => void {
  const previous = reporter;
  reporter = next;
  return () => {
    reporter = previous;
  };
}

function sameSet<T>(a: readonly T[], b: readonly T[]): boolean {
  return a.length === b.length && a.every((x) => b.includes(x));
}

export function presentPayment(offer: PurchaseOffer, session: Session, ctx: PaymentContext = {}): PaymentPresentation {
  const asset = assetKey(offer.asset);
  const inconsistencies: Inconsistency[] = [];
  const flag = (code: InconsistencyCode, detail: string) => {
    const issue = { code, asset, detail };
    inconsistencies.push(issue);
    (ctx.report ?? reporter)(issue);
  };

  if (identitySale(offer) !== offer.sale) {
    flag("saleIdentityMismatch", `a ${offer.sale} ${offer.kind} on a ${offer.asset.token.kind} id is judged as a resale`);
  }
  const rule = ruleFor(offer, session);
  const server = offer.eligibility;
  const manaOnly = !rule.allowed.includes("credits");
  const primary = rule.default ?? "mana";

  if (manaOnly && server.allowed.includes("credits")) flag("creditsOnRestricted", "the server offered credits on a MANA-only line");
  if (!rule.allowed.includes("mana") && server.allowed.includes("mana")) {
    flag("manaWithoutWallet", "the server offered MANA on an eligible line to a session without a web3 wallet");
  }
  for (const method of rule.allowed) {
    if (!server.allowed.includes(method)) flag("serverNarrower", `the server does not offer ${method}, which the rule offers`);
  }
  if (server.default !== rule.default) flag("defaultMismatch", `the server's default is ${server.default}, the rule's ${rule.default}`);
  if (manaOnly && offer.quotes.some((q) => q.method === "credits")) {
    flag("creditsQuoteOnRestricted", "a credit price was quoted for a MANA-only line; it is not shown");
  }

  const creditReasons = server.reasons.filter((r) => CREDIT_REASONS.includes(r));
  if (manaOnly && creditReasons.length > 0) flag("creditReasonOnRestricted", `dropped ${creditReasons.join(", ")}`);
  const serverReasons = manaOnly ? server.reasons.filter((r) => !CREDIT_REASONS.includes(r)) : server.reasons;
  if (!sameSet(serverReasons, rule.reasons)) {
    flag("reasonsMismatch", `server [${server.reasons.join(", ")}], rule [${rule.reasons.join(", ")}]`);
  }
  const reasons = serverReasons.length > 0 ? serverReasons : rule.reasons;

  let guidance: WalletGuidance | null = null;
  if (rule.guidance) {
    const served = server.guidance;
    const agrees =
      served !== null &&
      served.chainId === rule.guidance.chainId &&
      served.nativeGasRequired === rule.guidance.nativeGasRequired &&
      served.account === rule.guidance.account;
    if (!agrees) flag("guidanceMismatch", "the wallet guidance is missing or names another network or account");
    guidance = agrees ? served : rule.guidance;
  } else if (server.guidance) {
    flag("guidanceMismatch", "wallet guidance on a line that needs none");
  }

  const options: PaymentOptionView[] = [];
  for (const method of rule.allowed) {
    const outage = offer.unavailable.find((u) => u.method === method);
    if (!server.allowed.includes(method)) {
      options.push({ method, quote: null, charge: null, state: { kind: "unavailable", missing: outage?.missing ?? null, withheld: true }, mixed: null });
      continue;
    }
    const quote = offerQuote(offer, method);
    if (!quote) {
      if (!outage) flag("missingQuote", `no ${method} quote and no stated outage`);
      options.push({ method, quote: null, charge: null, state: { kind: "unavailable", missing: outage?.missing ?? null }, mixed: null });
      continue;
    }
    const positive = quote.method === "credits" ? quote.quoted > 0 : quote.amount > 0n;
    if (!positive) {
      flag("nonPositiveQuote", `the ${method} quote is not positive`);
      options.push({ method, quote: null, charge: null, state: { kind: "unavailable", missing: null }, mixed: null });
      continue;
    }
    options.push(optionView(quote, session, ctx));
  }
  if (options.length === 0) flag("nothingOffered", "no payment method is presentable for this line");

  const manaOption = options.find((o) => o.method === "mana");
  const creditsQuote = options.find((o) => o.method === "credits")?.quote;
  const splitOffered = ctx.split === true || splitForTests;
  if (!manaOnly && splitOffered && offer.splittable === true && manaOption?.quote?.method === "mana" && creditsQuote?.method === "credits") {
    manaOption.mixed = mixedPayment(creditsQuote.quoted, manaOption.quote.amount, ctx);
  }

  return { primary, options, guidance, reasons, manaOnly, inconsistencies };
}

/**
 * The presentation of a line the server has not priced (the quote route is missing or failing): the
 * rule mirror's choices for what the line identifies, each unavailable, so an outage keeps credits
 * first on an eligible line and MANA only (with its reasons and guidance) on a restricted one.
 */
export function presentUnpriced(rule: Eligibility): PaymentPresentation {
  const manaOnly = !rule.allowed.includes("credits");
  return {
    primary: rule.default ?? "mana",
    options: rule.allowed.map((method) => ({ method, quote: null, charge: null, state: { kind: "unavailable", missing: null }, mixed: null })),
    guidance: rule.guidance,
    reasons: manaOnly ? rule.reasons.filter((r) => !CREDIT_REASONS.includes(r)) : rule.reasons,
    manaOnly,
    inconsistencies: [],
  };
}

function optionView(quote: Quote, session: Session, ctx: PaymentContext): PaymentOptionView {
  if (quote.method === "credits") {
    const charge = chargeForQuote(quote.quoted);
    let state: OptionState = { kind: "ready" };
    if (session.kind === "signedOut") state = { kind: "signInRequired" };
    else if (charge !== null && ctx.creditsBalance != null && ctx.creditsBalance < charge) {
      state = { kind: "topUpRequired", balance: ctx.creditsBalance, required: charge, short: subCents(charge, ctx.creditsBalance)! };
    }
    return { method: "credits", quote, charge, state, mixed: null };
  }
  let state: OptionState = { kind: "ready" };
  if (!hasWallet(session)) state = { kind: "walletRequired" };
  else if (ctx.manaBalance != null && ctx.manaBalance < quote.amount) {
    state = {
      kind: "insufficientMana",
      balance: ctx.manaBalance,
      required: quote.amount,
      short: (quote.amount - ctx.manaBalance) as ManaWei,
    };
  }
  return { method: "mana", quote, charge: null, state, mixed: null };
}

/**
 * Upstream's 'combined' rail, kept inside the MANA option: the whole credits the balance holds, then
 * MANA for the remainder, rounded up. Null when credits alone or MANA alone is the whole story.
 */
function mixedPayment(priceCents: UsdCents, priceWei: ManaWei, ctx: PaymentContext): MixedPayment | null {
  if (ctx.creditsBalance == null || ctx.creditsBalance <= 0) return null;
  const leg = wholeCreditsFloor(ctx.creditsBalance);
  if (leg <= 0 || leg >= priceCents) return null;
  const remainder = subCents(priceCents, leg);
  const manaWei = remainder === null ? null : manaForRemainder(remainder, priceCents, priceWei);
  if (manaWei === null) return null;
  if (ctx.manaBalance != null && ctx.manaBalance < manaWei) return null;
  return { priceCents, creditsCents: leg, credits: creditsFloor(leg), manaWei };
}
