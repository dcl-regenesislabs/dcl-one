// from: shop@94584a5c:app/src/hooks/useAccountWatcher.ts, app/src/hooks/useWalletChain.ts, app/src/store/wallet.ts
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { useWalletAccount } from "@dcl/one-ui/apps/shop/wallet-account";
import type { Eip1193Provider } from "@web-core/auth/eip1193";
import { sessionAccount, SIGNED_OUT, type Session } from "@shop/model/settlement";
import { shopCart, type CartStore } from "../cart/store";
import { isUserRejection, readChainId, requestChainSwitch } from "@shop/checkout/chain/wallet-network";
import { subscribeWallet } from "@web-core/auth/wallet-events";
import { applyWalletReturn } from "./returnTo";
import { shopSession, type ShopWalletHost } from "./session";

export type WalletChain = {
  chainId: number | null;
  pendingChainId: number | null;
  switchTo(chainId: number): Promise<void>;
};

export function useWalletChain(provider: Eip1193Provider | null): WalletChain {
  const [chainId, setChainId] = useState<number | null>(null);
  const [pendingChainId, setPending] = useState<number | null>(null);
  const pending = useRef<number | null>(null);

  useEffect(() => {
    if (!provider) {
      setChainId(null);
      return;
    }
    let live = true;
    const refresh = () => {
      readChainId(provider).then(
        (next) => live && setChainId(next),
        () => {
        },
      );
    };
    refresh();
    const off = subscribeWallet(provider, {
      onChainChanged: () => {
        pending.current = null;
        setPending(null);
        refresh();
      },
      onAccountsChanged: refresh,
    });
    return () => {
      live = false;
      off();
    };
  }, [provider]);

  const switchTo = useCallback(
    async (target: number) => {
      if (!provider || target === chainId || pending.current !== null) return;
      pending.current = target;
      setPending(target);
      try {
        await requestChainSwitch(provider, target);
        setChainId(await readChainId(provider));
      } catch (e) {
        if (!isUserRejection(e)) console.warn("[shop/wallet] network switch failed", e);
      } finally {
        pending.current = null;
        setPending(null);
      }
    },
    [provider, chainId],
  );

  return { chainId, pendingChainId, switchTo };
}

export { useWalletAccount };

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
