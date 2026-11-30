import { useCallback, useEffect, useRef, useState } from "react";

import type { Eip1193Provider } from "../../../web-core/auth/eip1193";
import { isUserRejection, readChainId, requestChainSwitch } from "@shop/checkout/chain/network";
import { subscribeWallet } from "../../../web-core/auth/wallet-events";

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
