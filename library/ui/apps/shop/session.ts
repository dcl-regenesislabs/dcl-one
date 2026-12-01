import type { AuthIdentity } from "../../../web-core/auth/identity";
import type { Eip1193Provider } from "../../../web-core/auth/eip1193";
import { parseEvmAddress } from "@shop/model/address";
import { SIGNED_OUT, type Session } from "@shop/model/settlement";

import type { WalletKind } from "../../../shop/checkout/lib/wallet-kind";

export type { WalletKind } from "../../../shop/checkout/lib/wallet-kind";

export type ShopWalletHost = {
  identity: AuthIdentity | null;
  walletKind: WalletKind | null;
  provider?: (() => Eip1193Provider | null) | null;
  onSignIn?(): void;
  onConnectWallet?(): void;
  onSwitchAccount?(): void;
  resolving?: boolean;
  /**
   * Whether a web3 `walletKind` may use the Marketplace (market/access.tsx): it is how the account signed in (recorded
   * at sign-in, not guessed from what this browser has installed) and a wallet here can sign as it. Unset means it may.
   */
  web3Usable?: boolean;
};

export function isExpiredIdentity(identity: AuthIdentity, now: number = Date.now()): boolean {
  const at = Date.parse(identity.expiration);
  return !Number.isFinite(at) || at <= now;
}

export function shopSession(host: Pick<ShopWalletHost, "identity" | "walletKind">, now: number = Date.now()): Session {
  const identity = host.identity;
  if (!identity || isExpiredIdentity(identity, now)) return SIGNED_OUT;
  const address = parseEvmAddress(identity.signer);
  if (!address) return SIGNED_OUT;
  return host.walletKind === "web3" ? { kind: "web3", wallet: address } : { kind: "web2", account: address };
}
