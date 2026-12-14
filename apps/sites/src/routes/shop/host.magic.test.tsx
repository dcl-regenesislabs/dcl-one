// @vitest-environment jsdom
import { renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true, $RefreshSig$: () => (type: unknown) => type, $RefreshReg$: () => {} });
});
const ACCOUNT = "0x0000000000000000000000000000000000000b0b";
vi.mock("@/data/lib/auth/index", () => ({
  useAuth: () => ({ identity: { signer: ACCOUNT, expiration: new Date(Date.now() + 3_600_000), authChain: [] }, disconnect: vi.fn() }),
}));
vi.mock("@/features/components/auth/signin-store", () => ({ openSignIn: vi.fn() }));

import { recordSignIn, forgetSignIn } from "@/data/lib/auth/signin-kind";
import { markMagicSession } from "@/data/lib/auth/magic-session";
import { useSitesShopHost } from "./host";

const wrapper = ({ children }: { children: ReactNode }) => <MemoryRouter initialEntries={["/shop/cart"]}>{children}</MemoryRouter>;

afterEach(() => {
  forgetSignIn();
  localStorage.clear();
  vi.unstubAllEnvs();
  delete (window as Window & { __DCL_PUBLIC__?: unknown }).__DCL_PUBLIC__;
});

describe("the Shop's wallet host for a Magic sign-in (no thirdweb session)", () => {
  it("is a managed host with the in-app signer, as the in-world Shop's wallet, signing only as its account", async () => {
    recordSignIn(ACCOUNT, "managed");
    markMagicSession();
    (window as Window & { __DCL_PUBLIC__?: { magicApiKey: string } }).__DCL_PUBLIC__ = { magicApiKey: "pk_example123" };
    const { result } = renderHook(() => useSitesShopHost(), { wrapper });
    expect(result.current.walletKind).toBe("managed");
    const provider = result.current.provider?.();
    expect(provider).toBeTruthy();
    expect(await provider!.request({ method: "eth_accounts" })).toEqual([ACCOUNT]);
    await expect(provider!.request({ method: "eth_signTypedData_v4", params: ["0x0000000000000000000000000000000000000001", "{}"] })).rejects.toMatchObject({ code: 4100 });
    await expect(provider!.request({ method: "eth_sendTransaction", params: [{}] })).rejects.toMatchObject({ code: 4200 });
  });

  it("has no signer when this browser holds no Magic session for the account (signing in again is asked instead)", () => {
    recordSignIn(ACCOUNT, "managed");
    (window as Window & { __DCL_PUBLIC__?: { magicApiKey: string } }).__DCL_PUBLIC__ = { magicApiKey: "pk_example123" };
    const { result } = renderHook(() => useSitesShopHost(), { wrapper });
    expect(result.current.walletKind).toBe("managed");
    expect(result.current.provider).toBeNull();
  });
});
