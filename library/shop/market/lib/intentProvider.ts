// A wallet bound to one confirmed operation (`signingIntent.ts`). A confirmation point (the screen where the account
// confirms a listing, a bid, a transfer, a purchase or a NAME) turns what it showed into a confirmed intent
// (`confirmIntent`) and wraps the wallet in `intentProvider(wallet, intent, live)`; the operation's builders sign through
// that wrapper. An intent signs once; a purchase signs each of its units once, a call (a cart's group) at a time.
//
// For typed data that moves an asset (`boundKind`):
//  - a signer that asks the account nothing (an email account's in-app wallet) refuses it on its own `request`, and
//    signs it only through the entry it registers here (`registerBoundSigner`). The wrapper calls that entry only for a
//    confirmed intent not used before, with typed data that is exactly the intent, while the confirmation is `live`;
//  - a browser wallet asks its user itself, so it is asked as before: a mismatch is not refused but reported, as a
//    console warning and to the reporter the host sets (`intentReports.ts`; Sites counts each as a
//    `signing_intent_mismatch` event), until the count shows the check fits every wallet flow.
// Everything else (approvals, cancellations, reads, events) goes to the wallet unchanged, under its own rules.

import { ReviewEndedError } from "../../model/review";
import { reportIntentMismatch } from "./intentReports";
import { boundKind, checkSigningIntent, IntentMismatchError, type MismatchReason, type SigningIntent } from "./signingIntent";

/** The EIP-1193 surface this needs; structural, so any host's provider type fits. */
export interface RequestProvider {
  request(args: { method: string; params?: unknown }): Promise<unknown>;
}

declare const CONFIRMED: unique symbol;
/** An intent a confirmation point made (`confirmIntent`); a plain object built anywhere else is not one. */
export type ConfirmedIntent<I extends SigningIntent = SigningIntent> = Readonly<I> & { readonly [CONFIRMED]: true };

/** Signs `typedData` for `from` against `intent`; the signer checks both again before it signs. */
export type BoundSign = (from: string, typedData: unknown, intent: ConfirmedIntent) => Promise<string>;

/** A refusal before the wallet: EIP-1193's 4100 (unauthorized), so the flows report it as a failure, not a decline. */
export class IntentRefusedError extends Error {
  override name = "IntentRefusedError";
  readonly code = 4100;
}

// Held here and keyed by object, never on the objects themselves: nothing reading a provider or an intent finds them.
const boundSigners = new WeakMap<object, BoundSign>();
const confirmed = new WeakSet<object>();
const spent = new WeakSet<object>();
// A purchase's units signed so far, by index: the intent is spent once every unit is.
const spentUnits = new WeakMap<object, Set<number>>();
const NONE: ReadonlySet<number> = new Set();
const INTENT_KINDS: ReadonlySet<string> = new Set<SigningIntent["kind"]>(["listing", "bid", "transfer", "purchase", "name"]);

/** A private copy of `value`, frozen all the way down: what the screen confirmed can't change after it. */
function frozenCopy<T>(value: T): T {
  if (Array.isArray(value)) return Object.freeze(value.map(frozenCopy)) as T;
  if (typeof value === "object" && value !== null) {
    return Object.freeze(Object.fromEntries(Object.entries(value).map(([key, field]) => [key, frozenCopy(field)]))) as T;
  }
  return value;
}

/**
 * What the account confirmed, as the screen showed it, made into an intent that signs at most once (a purchase: each unit
 * at most once). Only the confirmation points call this (Sites' `signing-intents.boundary.test.ts` lists them).
 */
export function confirmIntent<I extends SigningIntent>(intent: I): ConfirmedIntent<I> {
  const frozen = frozenCopy(intent);
  confirmed.add(frozen);
  return frozen as unknown as ConfirmedIntent<I>;
}

/** Registers the entry through which `provider` signs bound typed data, for `intentProvider` alone to call. Once. */
export function registerBoundSigner(provider: object, sign: BoundSign): void {
  if (boundSigners.has(provider)) throw new Error("This wallet's bound signer is already registered.");
  boundSigners.set(provider, sign);
}

/**
 * The typed data as one private copy, read once: what is checked is what is signed, even if the caller still holds (and
 * changes) the object it passed. Through JSON, as every wallet receives it; null when it is not JSON.
 */
export function typedDataSnapshot(data: unknown): unknown {
  try {
    return JSON.parse(typeof data === "string" ? data : JSON.stringify(data, (_key, value: unknown) => (typeof value === "bigint" ? value.toString() : value)));
  } catch {
    return null;
  }
}

type Problem = MismatchReason | "unconfirmed" | "spent" | "account";

/** The reason `checkSigningIntent` refused; typed data it couldn't even read is refused as its message. */
const reasonOf = (e: unknown): MismatchReason => (e instanceof IntentMismatchError ? e.reason : "message");

/** Why `typed` may not be signed for `from` under `intent`, or the units it settles (a purchase's) when it may. */
function problemWith(intent: ConfirmedIntent, from: string, typed: unknown): { problem: Problem } | { units: number[] } {
  if (!confirmed.has(intent)) return { problem: "unconfirmed" };
  if (spent.has(intent)) return { problem: "spent" };
  if (from.toLowerCase() !== intent.account.toLowerCase()) return { problem: "account" };
  const used = spentUnits.get(intent) ?? NONE;
  try {
    return { units: checkSigningIntent(intent, typed, used) };
  } catch (e) {
    const reason = reasonOf(e);
    // A call that fits only units already signed for is one signed again.
    if (reason === "units" && used.size > 0) {
      try {
        checkSigningIntent(intent, typed);
        return { problem: "spent" };
      } catch {
        // Not those units either: the mismatch stands.
      }
    }
    return { problem: reason };
  }
}

/** Marks what a signature uses: a purchase's `units` (the intent, once all are), any other intent whole. */
function spend(intent: ConfirmedIntent, units: readonly number[]): void {
  if (intent.kind !== "purchase") {
    spent.add(intent);
    return;
  }
  const used = spentUnits.get(intent) ?? new Set<number>();
  for (const unit of units) used.add(unit);
  spentUnits.set(intent, used);
  if (used.size >= intent.units.length) spent.add(intent);
}

/**
 * `provider` as the confirmed `intent` may use it. `live` is the confirmation (the screen's review token): an in-app
 * wallet's bound typed data is refused once it has ended, before signing and again before its signature is handed back.
 */
export function intentProvider<P extends RequestProvider>(provider: P, intent: ConfirmedIntent, live: () => boolean): P {
  const request = async (args: { method: string; params?: unknown }): Promise<unknown> => {
    if (args.method !== "eth_signTypedData_v4") return provider.request(args);
    const params = Array.isArray(args.params) ? (args.params as unknown[]) : [];
    const typed = typedDataSnapshot(params[1]);
    const kind = boundKind(typed);
    if (kind === null) return provider.request(args);
    const from = typeof params[0] === "string" ? params[0] : "";
    const checked = problemWith(intent, from, typed);
    const bound = boundSigners.get(provider);
    if (!bound) {
      if ("problem" in checked) {
        console.warn(`[shop] signing intent mismatch, asked of the browser wallet anyway: ${intent.kind} ${kind} ${checked.problem}`);
        reportIntentMismatch({ intent: INTENT_KINDS.has(intent.kind) ? intent.kind : "unknown", kind, reason: checked.problem });
      }
      // What the wallet is asked counts as used: an intent whole, a purchase's units when the call fit them.
      if (confirmed.has(intent)) spend(intent, "units" in checked ? checked.units : []);
      // The wallet gets what was checked: a string as it came (it cannot change), an object as its snapshot.
      return provider.request(typeof params[1] === "string" ? args : { ...args, params: [params[0], typed] });
    }
    if ("problem" in checked) {
      throw new IntentRefusedError(checked.problem === "spent" ? "This was already signed once." : "This isn't what you confirmed, so nothing was signed.");
    }
    if (!live()) throw new ReviewEndedError();
    // Used from here on, whatever the signer answers: a signature that fails may still have been made.
    spend(intent, checked.units);
    const signature = await bound(from, typed, intent);
    if (!live()) throw new ReviewEndedError();
    return signature;
  };
  // The wrapper keeps the provider's own members (events, flags) and replaces only `request`.
  return new Proxy(provider, {
    get(target, key, receiver) {
      if (key === "request") return request;
      const value = Reflect.get(target, key, receiver);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}
