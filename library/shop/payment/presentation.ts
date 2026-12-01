import type { ManaWei, UsdCents } from "../model/money";
import type { MissingFact, PaymentMethod, Quote, Reason, WalletGuidance } from "../model/payment";

export type OptionState =
  | { kind: "ready" }
  /** Signed out: sign in (and buy credits as needed) to pay with credits. */
  | { kind: "signInRequired" }
  /** The balance does not cover the whole-credit charge: offer an explicit top-up. */
  | { kind: "topUpRequired"; balance: UsdCents; required: UsdCents; short: UsdCents }
  | { kind: "insufficientMana"; balance: ManaWei; required: ManaWei; short: ManaWei }
  /** A MANA-only line for a session without a web3 wallet: the guidance says how to get one. */
  | { kind: "walletRequired" }
  /**
   * The rule offers the method but the server cannot price it now, or (`withheld`) does not offer it at
   * all, e.g. a credits kill switch: the option stays on screen, unavailable, with a retry; never a switch.
   */
  | { kind: "unavailable"; missing: MissingFact | null; withheld?: boolean };

/**
 * Credits first, then MANA for the remainder: only ever inside the MANA option of an eligible line. `priceCents` is the
 * line's whole Credits quote, the price the credit is authorized against; `creditsCents` the part Credits pay.
 */
export type MixedPayment = { priceCents: UsdCents; creditsCents: UsdCents; credits: number; manaWei: ManaWei };

export type PaymentOptionView = {
  method: PaymentMethod;
  quote: Quote | null;
  /** The whole-credit amount a credits quote is debited at. */
  charge: UsdCents | null;
  state: OptionState;
  mixed: MixedPayment | null;
};

export type InconsistencyCode =
  | "creditsOnRestricted"
  | "creditsQuoteOnRestricted"
  | "manaWithoutWallet"
  | "serverNarrower"
  | "defaultMismatch"
  | "saleIdentityMismatch"
  | "creditReasonOnRestricted"
  | "reasonsMismatch"
  | "guidanceMismatch"
  | "missingQuote"
  | "nonPositiveQuote"
  | "nothingOffered";

export type Inconsistency = { code: InconsistencyCode; asset: string; detail: string };

export type PaymentPresentation = {
  /** The main action: credits for an eligible primary line, MANA for a restricted one. */
  primary: PaymentMethod;
  /** In presentation order (credits first); empty when the server offered nothing presentable. */
  options: PaymentOptionView[];
  /** Wallet/network/funding guidance for a MANA-only line without a web3 wallet. */
  guidance: WalletGuidance | null;
  reasons: Reason[];
  manaOnly: boolean;
  inconsistencies: Inconsistency[];
};
