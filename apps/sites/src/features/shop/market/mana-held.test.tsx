// @vitest-environment jsdom
import "../test-setup";
import { renderHook } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { describe, expect, it } from "vitest";

import { ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import { settlementChainId } from "@dcl/one-ui/apps/shop/checkout/chain/config";
import { manaBalanceKey } from "@shop/credits/mana-balance-query";
import { ShopServicesProvider } from "../checkout/services";
import { fixtureHost, type SessionKind } from "../discovery/fixtures";
import { useWeb2ManaHeld } from "./mana-held";

function held(session: SessionKind, balance: bigint | undefined, gasless = true): boolean | null {
  const host = fixtureHost(session);
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity, enabled: false } } });
  const account = host.identity?.signer ?? null;
  if (balance !== undefined) client.setQueryData(manaBalanceKey(account, settlementChainId()), balance);
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>
      <ShopWalletProvider host={host}>
        <ShopServicesProvider value={{ gasless }}>{children}</ShopServicesProvider>
      </ShopWalletProvider>
    </QueryClientProvider>
  );
  return renderHook(() => useWeb2ManaHeld(), { wrapper }).result.current;
}

describe("whether a web2 account holds MANA it can spend (the Marketplace's `mana` audience)", () => {
  it("is true with Polygon MANA above 0 and the relay on, false with none", () => {
    expect(held("web2", 10n ** 18n)).toBe(true);
    expect(held("web2", 0n)).toBe(false);
  });

  it("is unknown (null) while the balance is unread, so the account is not let in on a guess", () => {
    expect(held("web2", undefined)).toBeNull();
  });

  it("is false once the balance read failed, so a gate waiting on it ends instead of holding the page", async () => {
    const host = fixtureHost("web2");
    // The read already failed (its own retries spent): mounting does not try it again here.
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, retryOnMount: false, staleTime: Infinity } } });
    const key = manaBalanceKey(host.identity?.signer ?? null, settlementChainId());
    await client.fetchQuery({ queryKey: key, queryFn: () => Promise.reject(new Error("rpc down")) }).catch(() => undefined);
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>
        <ShopWalletProvider host={host}>
          <ShopServicesProvider value={{ gasless: true }}>{children}</ShopServicesProvider>
        </ShopWalletProvider>
      </QueryClientProvider>
    );
    expect(renderHook(() => useWeb2ManaHeld(), { wrapper }).result.current).toBe(false);
  });

  it("is false with the relay off: a web2 account holds no gas, so it is shown no MANA to spend", () => {
    expect(held("web2", 10n ** 18n, false)).toBe(false);
  });

  it("is read for a web3 kind the host only guessed, which the Marketplace counts as web2, so its gates never wait for good", () => {
    const host = { ...fixtureHost("web3"), web3Usable: false };
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity, enabled: false } } });
    client.setQueryData(manaBalanceKey(host.identity?.signer ?? null, settlementChainId()), 0n);
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>
        <ShopWalletProvider host={host}>
          <ShopServicesProvider value={{ gasless: true }}>{children}</ShopServicesProvider>
        </ShopWalletProvider>
      </QueryClientProvider>
    );
    expect(renderHook(() => useWeb2ManaHeld(), { wrapper }).result.current).toBe(false);
  });

  it("keeps the balance it read when a later re-read fails, rather than sending a holder away mid-flow", async () => {
    const host = fixtureHost("web2");
    const client = new QueryClient({ defaultOptions: { queries: { retry: false, retryOnMount: false, staleTime: Infinity } } });
    const key = manaBalanceKey(host.identity?.signer ?? null, settlementChainId());
    client.setQueryData(key, 10n ** 18n);
    await client.fetchQuery({ queryKey: key, queryFn: () => Promise.reject(new Error("rpc down")), staleTime: 0 }).catch(() => undefined);
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>
        <ShopWalletProvider host={host}>
          <ShopServicesProvider value={{ gasless: true }}>{children}</ShopServicesProvider>
        </ShopWalletProvider>
      </QueryClientProvider>
    );
    expect(renderHook(() => useWeb2ManaHeld(), { wrapper }).result.current).toBe(true);
  });

  it("is not asked of a web3 session or a signed-out visitor", () => {
    expect(held("web3", 10n ** 18n)).toBeNull();
    expect(held("signedOut", 10n ** 18n)).toBeNull();
  });
});
