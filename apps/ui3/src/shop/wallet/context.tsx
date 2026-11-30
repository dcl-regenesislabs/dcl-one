// from: shop@94584a5c:app/src/hooks/useAccountWatcher.ts, app/src/hooks/useWalletChain.ts, app/src/store/wallet.ts
import { createContext, useContext, useEffect, useMemo, type ReactNode } from "react";

import { useWalletAccount, useWalletChain, type WalletChain } from "@dcl/one-ui/apps/shop/wallet-account";
import { sessionAccount, SIGNED_OUT, type Session } from "@shop/model/settlement";
import { shopCart, type CartStore } from "../cart/store";
import { applyWalletReturn } from "./returnTo";
import { shopSession, type ShopWalletHost } from "./session";

export { useWalletAccount, useWalletChain, type WalletChain };

export type ShopWalletState = WalletChain & {
  host: ShopWalletHost | null;
  session: Session;
  account: string | null;
  walletAccount: string | null;
  accountMismatch: boolean;
  resolving: boolean;
  revision: string;
};

const SIGNED_OUT_STATE: ShopWalletState = {
  host: null,
  session: SIGNED_OUT,
  account: null,
  walletAccount: null,
  accountMismatch: false,
  resolving: false,
  chainId: null,
  pendingChainId: null,
  switchTo: async () => {},
  revision: "out",
};

const ShopWalletContext = createContext<ShopWalletState>(SIGNED_OUT_STATE);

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

export function useShopWallet(): ShopWalletState {
  return useContext(ShopWalletContext);
}
