// React wrappers for the LAND and NAME tests and stories: a router at `path` (with the Shop route the
// page expects) and the Shop's wallet context for a signed-out, web2 or web3 session.

import type { ReactNode } from "react";
import { MemoryRouter, Route, Routes } from "react-router";

import type { AuthIdentity } from "@web-core/auth/identity";
import type { Eip1193Provider } from "@web-core/auth/eip1193";
import { createCartStore, ShopWalletProvider } from "@dcl/one-ui/apps/shop/wallet-account";
import type { ShopWalletHost } from "@dcl/one-ui/apps/shop/session";

export type SessionKind = "signedOut" | "web2" | "web3";

export function testIdentity(signer: string, ms = 3_600_000): AuthIdentity {
  return {
    signer,
    ephemeral: { address: "0x0000000000000000000000000000000000000001", privateKey: `0x${"11".repeat(32)}` },
    expiration: new Date(Date.now() + ms).toISOString(),
    authChain: [],
  };
}

export type ShopHarnessProps = {
  children: ReactNode;
  session: SessionKind;
  account?: string;
  provider?: Eip1193Provider | null;
  path?: string;
  /** The history state of the entry at `path`, as a navigation leaves it (`navigate(path, { state })`). */
  state?: unknown;
  route?: string;
  host?: Partial<ShopWalletHost>;
};

export function ShopHarness({ children, session, account = "0x0000000000000000000000000000000000000b0b", provider = null, path = "/", state, route, host = {} }: ShopHarnessProps) {
  const walletHost: ShopWalletHost = {
    identity: session === "signedOut" ? null : testIdentity(account),
    walletKind: session === "web3" ? "web3" : session === "web2" ? "managed" : null,
    provider: provider ? () => provider : null,
    ...host,
  };
  return (
    <MemoryRouter initialEntries={[state === undefined ? path : { ...splitPath(path), state }]}>
      <ShopWalletProvider host={walletHost} cart={createCartStore({ storage: () => null })}>
        {route ? (
          <Routes>
            <Route path={route} element={children} />
            <Route path="*" element={<div data-testid="elsewhere" />} />
          </Routes>
        ) : (
          children
        )}
      </ShopWalletProvider>
    </MemoryRouter>
  );
}

/** A path's pathname and search, as a router entry takes them. */
function splitPath(path: string): { pathname: string; search: string } {
  const at = path.indexOf("?");
  return at < 0 ? { pathname: path, search: "" } : { pathname: path.slice(0, at), search: path.slice(at) };
}
