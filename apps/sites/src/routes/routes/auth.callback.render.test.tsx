// @vitest-environment jsdom
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { createMemoryRouter, RouterProvider } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});
vi.mock("@/features/auth/login/MagicCallback", () => ({ default: () => <p>magic callback</p> }));
const completeInAppSession = vi.hoisted(() => vi.fn());
vi.mock("@/data/lib/auth/context", () => ({ useAuth: () => ({ completeInAppSession, error: null }) }));
const getWalletForToken = vi.hoisted(() => vi.fn());
vi.mock("@/data/lib/auth/thirdweb/index", () => ({ getWalletForToken }));
const postAuthCallback = vi.hoisted(() => vi.fn(async () => {}));
vi.mock("@/data/lib/auth/session-change", () => ({ postAuthCallback }));
const attribute = vi.hoisted(() => vi.fn(async () => true));
vi.mock("@/data/lib/catalyst/social/referrals", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/social/referrals")>()),
  attributeInvitedSignIn: attribute,
}));

import AuthCallbackRoute from "./auth.callback";

function at(search: string) {
  const router = createMemoryRouter(
    [
      { id: "callback", path: "/auth/callback", Component: AuthCallbackRoute as never },
      { id: "download", path: "/download", Component: () => <p>downloaded</p> },
    ],
    {
      initialEntries: [`/auth/callback${search}`],
      hydrationData: { loaderData: { callback: { magicApiKey: "pk_example123" } } },
    },
  );
  render(<RouterProvider router={router} />);
}

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("the sign-in callback", () => {
  it("hands Magic's return, which carries only its state, to Magic", () => {
    at("?state=abc&magic_oauth_request_id=1");
    expect(screen.getByText("magic callback")).toBeTruthy();
  });

  it("keeps an in-app return that came back without a result on its own message", () => {
    at("?next=%2Fshop");
    expect(screen.queryByText("magic callback")).toBeNull();
    expect(screen.getByText("Sign-in didn't return a result. Please try again.")).toBeTruthy();
  });

  it("attributes the invite referrer from next before navigating after an in-app sign-in", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    const identity: AuthIdentity = {
      signer: "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295",
      ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
      expiration: "2999-01-01T00:00:00.000Z",
      authChain: [],
    };
    getWalletForToken.mockResolvedValueOnce(identity.signer);
    completeInAppSession.mockResolvedValueOnce(identity);
    const authResult = encodeURIComponent(JSON.stringify({ token: "tok-1" }));
    const next = encodeURIComponent(`/download?referrer=${inviter}`);
    at(`?authResult=${authResult}&next=${next}`);
    await waitFor(() => expect(screen.getByText("downloaded")).toBeTruthy());
    expect(attribute).toHaveBeenCalledWith(identity, inviter);
  });
});
