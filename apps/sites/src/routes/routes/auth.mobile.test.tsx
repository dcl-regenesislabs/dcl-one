// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { createRoutesStub } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";
import type { MobileSignIn } from "@/features/auth/mobile/mobile-flow";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});


// The sign-in page and the handoff stand in as what the route hands them.
const signedIn = vi.hoisted(() => ({ current: null as ((identity: AuthIdentity) => void) | null }));
vi.mock("@/features/auth/login/LoginPage", () => ({
  default: ({ handoff }: { handoff: { onSignedIn: (identity: AuthIdentity) => void } }) => {
    signedIn.current = handoff.onSignedIn;
    return <p>sign-in page</p>;
  },
}));
vi.mock("../lib/auth-mobile-handoff", () => ({
  MobileHandoff: ({ identity, signIn, authApiUrl }: { identity: AuthIdentity; signIn: MobileSignIn; authApiUrl: string }) => (
    <p>{`handoff ${identity.signer} ${signIn.authRequestId} ${authApiUrl}`}</p>
  ),
}));

import { MALFORMED_MOBILE_LINK } from "@/features/auth/mobile/mobile-flow";

import AuthMobileRoute from "./auth.mobile";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
const SIGNER = "0x1234567890abcdef1234567890abcdef12345678";
const IDENTITY: AuthIdentity = {
  signer: SIGNER,
  ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
  expiration: new Date(Date.now() + 90 * 86_400_000).toISOString(),
  authChain: [{ type: "SIGNER", payload: SIGNER, signature: "" }],
};

function data(signIn: MobileSignIn | null) {
  return { signIn, provider: null, layoutVariant: null, magicApiKey: null, authApiUrl: "/auth-api", testAuth: null };
}

let loaded = data(null);

/** The route as its loader's data hands it to the page. */
async function open() {
  const Stub = createRoutesStub([{ path: "/auth/mobile", Component: AuthMobileRoute, loader: () => loaded }]);
  await act(async () => {
    render(<Stub initialEntries={["/auth/mobile"]} />);
  });
}

beforeEach(() => {
  loaded = data({ authRequestId: REQUEST, userId: null, sessionId: null });
  signedIn.current = null;
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("/auth/mobile", () => {
  it("shows the sign-in page, then hands the session it made to the app, for the app's request", async () => {
    await open();
    expect(await screen.findByText("sign-in page")).toBeTruthy();
    await act(async () => {
      signedIn.current!(IDENTITY);
    });
    expect(screen.queryByText("sign-in page")).toBeNull();
    expect(screen.getByText(`handoff ${SIGNER} ${REQUEST} /auth-api`)).toBeTruthy();
  });

  it("signs nothing for a link whose request id is damaged", async () => {
    loaded = data(null);
    await open();
    expect((await screen.findByRole("alert")).textContent).toBe(MALFORMED_MOBILE_LINK);
    expect(screen.queryByText("sign-in page")).toBeNull();
    expect(signedIn.current).toBeNull();
  });

  it("signs nothing inside another page, however it is framed", async () => {
    for (const top of [() => ({}) as Window, () => {
      throw new DOMException("cross-origin", "SecurityError");
    }]) {
      const spy = vi.spyOn(window, "top", "get").mockImplementation(top as () => Window);
      await open();
      expect((await screen.findByRole("alert")).textContent).toBe("Open this page in its own tab to sign in.");
      expect(screen.queryByText("sign-in page")).toBeNull();
      expect(signedIn.current).toBeNull();
      cleanup();
      spy.mockRestore();
    }
  });
});
