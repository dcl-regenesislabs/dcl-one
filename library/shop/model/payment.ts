import type { EvmAddress } from "./address";
import type { ChainId } from "./chain";
import type { ManaWei, UsdCents } from "./money";

export type PaymentMethod = "credits" | "mana";

export type Reason =
  | "creditsFirst"
  | "manaSecond"
  | "signInForCredits"
  | "secondarySale"
  | "landOrRental"
  | "notDecentralandItem"
  | "bundle"
  | "creditsChainUnsupported"
  | "unsupportedCombination";

/** For a session without a web3 wallet on a MANA-only purchase. It never suggests credits. */
export type WalletGuidance = {
  chainId: ChainId;
  nativeGasRequired: boolean;
  /** The signed-in account whose wallet to set up; null when signed out. */
  account: EvmAddress | null;
};

export type MissingFact = "contractRegistry" | "collectionItem" | "nameRegistry" | "manaUsdRate";

/** `policy::Quote`: what one line costs in its chosen method. */
export type Quote = { method: "credits"; quoted: UsdCents } | { method: "mana"; amount: ManaWei };
