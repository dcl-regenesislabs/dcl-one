// The context every purchase rail runs in: who is buying, the wallet that signs (the web Shop's EIP-1193 seam),
// the read-only chain access, the one Shop client, and how the relay is reached. Upstream threaded an
// ethers Signer and read the session from a zustand store; here it is one explicit value, so a rail
// can run in the Explorer, in sites, or against fakes in a test with the same code.

import type { ReceiptWaitOptions } from "@shop/checkout/settlement-resolvers";
import type { Eip1193Provider } from "../../../../../web-core/auth/eip1193";
import type { ShopClient } from "@shop/api/shop";
import type { WalletKind } from "../../session";
import type { ChainReader } from "../chain/rpc";
import type { ReviewToken } from "@shop/model/review";

export type RailContext = {
  /** Lowercase buyer address: the signed session's account, which is also the beneficiary. */
  buyer: string;
  provider: Eip1193Provider;
  reader: ChainReader;
  client: ShopClient;
  walletKind: WalletKind | null;
  relayerUrl?: string;
  fetchImpl?: typeof fetch;
  /** Relayed rails on (the default) or off. */
  gasless?: boolean;
  /**
   * A MANA sale only through the relay, never sent from the wallet instead: the in-world Shop's, so a sale whose
   * answer is lost can be retried with the same meta-transaction nonce and land at most once.
   */
  relayOnly?: boolean;
  /** The browser's Web Locks an exact MANA grant runs under (the page's by default; null: none). */
  locks?: LockManager | null;
  /** The caller already holds the exact grant's lock (`exactGrantLock`): a credits + MANA sale takes it before its item's. */
  grantLockHeld?: boolean;
  /**
   * The buyer's confirmation this run serves (`@shop/model/review`): live while its dialog is open on the listing and terms
   * it was confirmed for. Every approval, credit authorization and sale the run starts reads it right before starting, and
   * after every wait on the wallet; once it has ended, nothing more is signed for or sent.
   */
  review: ReviewToken;
  /** Receipt/nonce wait tuning, for tests. */
  wait?: ReceiptWaitOptions;
};
