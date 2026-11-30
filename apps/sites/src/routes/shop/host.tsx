// The website supplies its recorded sign-in kind, account signer and API client to the Shop.
import { useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { useLocation } from "react-router";

import { identitySigner } from "@web-core/auth/shopRequest";
import { ShopServicesProvider, useShopServices, type ShopServices } from "@ui/shop/checkout/services";
import ShopChrome from "./frames/ShopChrome";
import ShopCreditsChip from "./frames/ShopCreditsChip";
import { ShopWalletProvider } from "@ui/shop/wallet/context";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import type { ShopWalletHost } from "@dcl/one-ui/apps/shop/session";
import type { AuthIdentity } from "@web-core/auth/identity";

import { useAuth } from "@/data/lib/auth/index";
import { browserProvider, currentWalletKind, inAppSessionFor, managedShopProvider, web3Usable } from "@/data/lib/auth/shop-wallet";
import { installSitesShopClient } from "@/data/lib/auth/shop-client";
import { openSignIn } from "@/features/components/auth/signin-store";
import SitesTopBar from "@/features/components/chrome/SitesTopBar";

const noSubscription = () => () => {};

/** The wallet host for the Shop from sites' auth; the return destination is the page the buyer is on. */
export function useSitesShopHost(): ShopWalletHost {
  const auth = useAuth();
  // The session lives in localStorage, which the server and the hydrating render cannot read: until
  // hydration is over, a null identity is unknown rather than signed out.
  const hydrated = useSyncExternalStore(noSubscription, () => true, () => false);
  const location = useLocation();
  const identity = auth.identity as AuthIdentity | null;
  const returnTo = useRef("");
  returnTo.current = `${location.pathname}${location.search}${location.hash}`;
  const { disconnect } = auth;
  return useMemo<ShopWalletHost>(() => {
    const walletKind = typeof window === "undefined" ? null : currentWalletKind(identity);
    const signIn = () => openSignIn({ redirectTo: returnTo.current });
    return {
      identity,
      walletKind,
      provider:
        walletKind === "web3"
          ? browserProvider
          : identity && inAppSessionFor(identity.signer)
            ? () => managedShopProvider(identity.signer)
            : null,
      onSignIn: signIn,
      onConnectWallet: signIn,
      // Signing in again leaves the page: Magic's logout gets to finish first.
      onSwitchAccount: () => {
        void disconnect().then(signIn);
      },
      resolving: !hydrated,
      web3Usable: typeof window === "undefined" || !identity ? true : web3Usable(identity),
    };
  }, [identity, disconnect, hydrated]);
}

/** The providers every Shop page needs, for a host that already knows its wallet host. */
export function ShopProviders({ host, services, children }: { host: ShopWalletHost; services?: Partial<ShopServices>; children: ReactNode }) {
  const value = useMemo<Partial<ShopServices>>(
    () => ({ signer: identitySigner(host.identity), ...services }),
    [host.identity, services],
  );
  return (
    <ShopWalletProvider host={host}>
      <ShopServicesProvider value={value}>{children}</ShopServicesProvider>
    </ShopWalletProvider>
  );
}

function ShopTopBar() {
  const { reader } = useShopServices();
  const wallet = useShopWallet();
  return (
    <SitesTopBar
      manaReader={reader}
      variant="sites"
      active="shop"
      signedIn={wallet.session.kind !== "signedOut"}
      account={wallet.account ?? undefined}
      onSignIn={wallet.host?.onSignIn}
      balances={<ShopCreditsChip />}
    />
  );
}

/** The web Shop frame and its document session. */
export default function SitesShopFrame({ children }: { children: ReactNode }) {
  useState(installSitesShopClient);
  const host = useSitesShopHost();
  return (
    <ShopProviders host={host}>
      <ShopChrome topbar={<ShopTopBar />}>{children}</ShopChrome>
    </ShopProviders>
  );
}
