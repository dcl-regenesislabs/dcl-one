import { ShopManaHeldContext } from "@dcl/one-ui/apps/shop/capabilities";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import type { ReactNode } from "react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { onTestFinished } from "vitest";

import type { AuthIdentity } from "@web-core/auth/identity";
import { nativeShopPages } from "./native-pages";
import { ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import type { ShopWalletHost, WalletKind } from "@dcl/one-ui/apps/shop/session";
import { fakeShop, fakeWallet, type FakeRoute, type FakeShop, type FakeWallet } from "@/features/shop/market/testing";
import { marketplaceOn } from "@/features/shop/market/testing-flags";
import { setShopClient } from "@shop/api/document-client";

export function testIdentity(signer: string, ms = 3_600_000): AuthIdentity {
  return {
    signer,
    ephemeral: { address: "0x0000000000000000000000000000000000000001", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(Date.now() + ms).toISOString(),
    authChain: [],
  };
}

export type Who = "signedOut" | "web2" | "web3";

export type Mounted = { shop: FakeShop; wallet: FakeWallet; host: ShopWalletHost; client: QueryClient; router: ReturnType<typeof createMemoryRouter> };

export function mountShop(opts: { path: string; who: Who; routes?: FakeRoute[]; wallet?: FakeWallet; host?: Partial<ShopWalletHost>; marketplace?: boolean | null; manaHeld?: boolean | null }): Mounted & ReturnType<typeof render> {
  // These are the Marketplace's pages: its rollout is on unless a test says otherwise (market/access.tsx then asks
  // each page's audience of the session, and of a web2 account's MANA for `mana`).
  // `null` declares nothing: the page asks the flags service (a test stubs it).
  if (opts.marketplace !== null) onTestFinished(marketplaceOn(opts.marketplace ?? true));
  const wallet = opts.wallet ?? fakeWallet();
  const shop = fakeShop(opts.routes ?? [], { signer: opts.who === "signedOut" ? null : wallet.address });
  setShopClient(shop.client);
  onTestFinished(() => setShopClient(null));
  const walletKind: WalletKind | null = opts.who === "web3" ? "web3" : opts.who === "web2" ? "managed" : null;
  const host: ShopWalletHost = {
    identity: opts.who === "signedOut" ? null : testIdentity(wallet.address),
    walletKind,
    provider: opts.who === "web3" ? () => wallet : null,
    ...opts.host,
  };
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, refetchOnWindowFocus: false } } });
  onTestFinished(() => client.clear());
  const router = createMemoryRouter([{ path: "/shop", children: nativeShopPages }], { initialEntries: [opts.path] });
  const view = render(
    <QueryClientProvider client={client}>
      <ShopWalletProvider host={host}>
        {/* Whether a web2 account holds Polygon MANA (the Marketplace's `mana` audience); unread (pending) unless a test says. */}
        <ShopManaHeldContext.Provider value={opts.manaHeld ?? null}>
          <RouterProvider router={router} />
        </ShopManaHeldContext.Provider>
      </ShopWalletProvider>
    </QueryClientProvider>,
  );
  return { ...view, shop, wallet, host, client, router };
}

/** For stories: the same providers around a single element, with a fixed session. */
export function StoryShell({ who, wallet, children, host }: { who: Who; wallet?: FakeWallet; children: ReactNode; host?: Partial<ShopWalletHost> }) {
  const w = wallet ?? fakeWallet();
  const shellHost: ShopWalletHost = {
    identity: who === "signedOut" ? null : testIdentity(w.address, 365 * 86_400_000),
    walletKind: who === "web3" ? "web3" : who === "web2" ? "managed" : null,
    provider: who === "web3" ? () => w : null,
    ...host,
  };
  return <ShopWalletProvider host={shellHost}>{children}</ShopWalletProvider>;
}
