import { createElement, useMemo, useSyncExternalStore, type ReactNode, createContext, useContext, useCallback, useEffect, useRef, useState } from "react";

import { shopSession, type ShopWalletHost } from "./session";
import { SIGNED_OUT, sessionAccount, type Session } from "@shop/model/settlement";
import type { Eip1193Provider } from "../../../web-core/auth/eip1193";
import { isUserRejection, readChainId, requestChainSwitch } from "@shop/checkout/chain/wallet-network";
import { subscribeWallet } from "../../../web-core/auth/wallet-events";

import { pageLocalStorage, pageSessionStorage } from "../../../web-core/pageStorage";
import { createCartStore as createStoredCart, type CartStorage, type CartSnapshot, type CartStore } from "../../../shop/cart/store";
import { applyWalletReturn, stashWalletReturn as stashReturn, takeWalletReturn as takeReturn, type WalletReturn } from "../../../shop/wallet/returnTo";

export function createCartStore(opts: { storage?: () => CartStorage | null; now?: () => number } = {}): CartStore {
  return createStoredCart({ ...opts, storage: opts.storage ?? pageLocalStorage });
}

export const shopCart = createCartStore();

export function useCart<T>(select: (snapshot: CartSnapshot) => T, store: CartStore = shopCart): T {
  return select(useSyncExternalStore(store.subscribe, store.getSnapshot, store.getServerSnapshot));
}

export function stashWalletReturn(entry: Omit<WalletReturn, "at">, now?: number): void {
  stashReturn(pageSessionStorage(), entry, now);
}

export function takeWalletReturn(now?: number): WalletReturn | null {
  return takeReturn(pageSessionStorage(), now);
}

export function useWalletAccount(provider: Eip1193Provider | null): string | null {
  const [account, setAccount] = useState<string | null>(null);
  useEffect(() => {
    if (!provider) {
      setAccount(null);
      return;
    }
    let live = true;
    let receivedAccountChange = false;
    const off = subscribeWallet(provider, {
      onAccountsChanged: (next) => {
        receivedAccountChange = true;
        setAccount(next);
      },
    });
    provider.request({ method: "eth_accounts" }).then(
      (list) => {
        if (live && !receivedAccountChange) {
          setAccount((list as string[] | undefined)?.[0]?.toLowerCase() ?? null);
        }
      },
      () => {},
    );
    return () => {
      live = false;
      off();
    };
  }, [provider]);
  return account;
}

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

export const ShopWalletContext = createContext<ShopWalletState>(SIGNED_OUT_STATE);

export function useShopWallet(): ShopWalletState {
  return useContext(ShopWalletContext);
}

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
    applyWalletReturn(pageSessionStorage(), account, cart);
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
  return createElement(ShopWalletContext.Provider, { value }, children);
}
