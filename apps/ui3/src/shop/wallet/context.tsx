// from: shop@94584a5c:app/src/hooks/useAccountWatcher.ts, app/src/hooks/useWalletChain.ts, app/src/store/wallet.ts
import { useEffect, useMemo, type ReactNode } from "react";

import { ShopWalletContext, useShopWallet, useWalletAccount, useWalletChain, type ShopWalletState, type WalletChain } from "@dcl/one-ui/apps/shop/wallet-account";
import { sessionAccount } from "@shop/model/settlement";
import { shopCart, type CartStore } from "../cart/store";
import { applyWalletReturn } from "./returnTo";
import { shopSession, type ShopWalletHost } from "./session";

export { useShopWallet, useWalletAccount, useWalletChain, type ShopWalletState, type WalletChain };

export function ShopWalletProvider({
  host,
  cart = shopCart,
  children,
}: {
  host: ShopWalletHost;
  cart?: CartStore;
  children: ReactNode;
}) {
  const session = useMemo(() => shopSession(host), [host.identity, host.walletKind]);
  const account = sessionAccount(session);
  const provider = useMemo(
    () => (session.kind === "web3" ? (host.provider?.() ?? null) : null),
    [session.kind, host.provider],
  );
  const chain = useWalletChain(provider);
  const walletAccount = useWalletAccount(provider);

  useEffect(() => {
    cart.scopeTo(account);
    applyWalletReturn(account, cart);
  }, [cart, account, session.kind]);

  const accountMismatch = !!walletAccount && !!account && walletAccount !== account;
  const resolving = !!host.resolving;
  const value = useMemo<ShopWalletState>(
    () => ({
      ...chain,
      host,
      session,
      account,
      walletAccount,
      accountMismatch,
      resolving,
      revision: `${session.kind}:${account ?? "-"}:${walletAccount ?? "-"}:${chain.chainId ?? "-"}`,
    }),
    [chain, host, session, account, walletAccount, accountMismatch, resolving],
  );
  return <ShopWalletContext.Provider value={value}>{children}</ShopWalletContext.Provider>;
}
