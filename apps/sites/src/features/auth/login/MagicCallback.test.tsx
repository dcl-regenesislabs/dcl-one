// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { getIdentity, setIdentity } from "@/data/lib/auth/session";
import type { AuthIdentity } from "@/data/lib/auth/types";

import MagicCallback from "./MagicCallback";

vi.hoisted(() => {
  Object.assign(window, { __vite_plugin_react_preamble_installed__: true });
});

const SIGNER = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";
const finish = vi.hoisted(() => vi.fn());
vi.mock("./magic", async (original) => ({ ...(await original<typeof import("./magic")>()), finishMagicSignIn: finish }));
const attribute = vi.hoisted(() => vi.fn(async () => true));
vi.mock("@/data/lib/catalyst/social/referrals", async (original) => ({
  ...(await original<typeof import("@/data/lib/catalyst/social/referrals")>()),
  attributeInvitedSignIn: attribute,
}));
const tracker = vi.hoisted(() => ({
  loginClick: vi.fn(),
  loginSuccess: vi.fn(),
  loginError: vi.fn(),
  otpVerified: vi.fn(),
  otpFailed: vi.fn(),
  otpResent: vi.fn(),
}));
vi.mock("../telemetry", () => ({ useAuthTracker: () => tracker }));

const assign = vi.fn();
const replace = vi.fn();
function at(search: string) {
  vi.stubGlobal("location", { href: `http://localhost:3000/auth/callback${search}`, origin: "http://localhost:3000", search, assign, replace });
}
const NONCE = "ab".repeat(16);
const PENDING = "dcl:auth:magic-return";
const state = (redirectTo: string) => btoa(JSON.stringify({ customData: JSON.stringify({ redirectTo, nonce: NONCE }) }));
const IDENTITY: AuthIdentity = {
  signer: SIGNER,
  ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
  expiration: new Date(Date.now() + 30 * 86_400_000).toISOString(),
  authChain: [{ type: "SIGNER", payload: SIGNER, signature: "" }],
};

beforeEach(() => {
  localStorage.clear();
  setIdentity(null);
  // The sign-in this tab started (startMagicSignIn).
  sessionStorage.setItem(PENDING, NONCE);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("returning from Magic", () => {
  it("keeps the signed session and goes on to the page the reader signed in from", async () => {
    finish.mockResolvedValueOnce(IDENTITY);
    at(`?state=${encodeURIComponent(state("/shop/items?sortBy=newest"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).toHaveBeenCalledWith("pk_example123");
    expect(getIdentity()?.signer).toBe(SIGNER);
    expect(localStorage.getItem(`single-sign-on-${SIGNER}`)).not.toBeNull();
    expect(assign).toHaveBeenCalledWith("/shop/items?sortBy=newest");
    // Count the web2 success once the account is known.
    expect(tracker.loginSuccess).toHaveBeenCalledWith(SIGNER, "web2");
  });

  it("never goes off-site, whatever the state carries", async () => {
    finish.mockResolvedValueOnce(IDENTITY);
    at(`?state=${encodeURIComponent(state("https://evil.example/steal"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(assign).toHaveBeenCalledWith("/");
  });

  it("goes back to sign-in when the reader cancelled at the provider or the OAuth session was already used", async () => {
    at(`?error=access_denied&state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(replace).toHaveBeenCalledWith("/auth/login?redirectTo=%2Fshop");
    cleanup();

    finish.mockRejectedValueOnce(Object.assign(new Error("used"), { code: "MISSING_PKCE_METADATA" }));
    sessionStorage.setItem(PENDING, NONCE);
    at(`?state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(replace).toHaveBeenCalledTimes(2);
  });

  it("finishes no sign-in on a visit that is no return from Magic", async () => {
    at("");
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(getIdentity()).toBeNull();
    expect(replace).toHaveBeenCalledWith("/auth/login?redirectTo=%2F");
  });

  it("finishes no sign-in this tab did not start: a replay from the history, another tab, a crafted link", async () => {
    at(`?state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).toHaveBeenCalledOnce();
    cleanup();

    // The same return again: its sign-in is used up.
    at(`?state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).toHaveBeenCalledOnce();
    expect(replace).toHaveBeenCalledWith("/auth/login?redirectTo=%2Fshop");
  });

  it("shows a provider failure other than a cancel, without finishing", async () => {
    at(`?error=server_error&error_description=${encodeURIComponent("Provider unavailable")}&state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("Provider unavailable");
  });

  it("says social sign-in is not configured where the site has no Magic key", async () => {
    at(`?state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey={null} />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("Social sign-in is not configured on this site.");
  });

  it("shows the failure with Try Again, which returns to sign-in", async () => {
    finish.mockRejectedValueOnce(new Error("Magic said no"));
    at(`?state=${encodeURIComponent(state("/shop"))}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(screen.getByTestId("connection-status").textContent).toBe("Something went wrong. Please try again.");
    expect(screen.getByTestId("connection-error-detail").textContent).toBe("Magic said no");
    expect(getIdentity()).toBeNull();
    act(() => screen.getByRole("button", { name: "Try Again" }).click());
    expect(replace).toHaveBeenCalledWith("/auth/login?redirectTo=%2Fshop");
  });
});

describe("returning from Magic in the mobile app's sign-in", () => {
  const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
  const mobileState = (extra: Record<string, unknown> = {}) =>
    btoa(
      JSON.stringify({
        customData: JSON.stringify({
          redirectTo: "/",
          nonce: NONCE,
          isMobileFlow: true,
          authRequestId: REQUEST,
          mobileUserId: "user-1",
          mobileSessionId: "session-1",
          ...extra,
        }),
      }),
    );

  it("signs a three-month session for the app, keeps nothing here, and hands it to the mobile view", async () => {
    finish.mockResolvedValueOnce(IDENTITY);
    at(`?state=${encodeURIComponent(mobileState({ loginMethod: "apple" }))}`);
    const handoff = vi.fn((_identity: unknown, _signIn: unknown, _onHandedOff: () => void) => <p>handing over</p>);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" mobileHandoff={handoff} />);
    });
    expect(finish).toHaveBeenCalledWith("pk_example123", 3 * 30 * 24 * 60 * 60 * 1000, { requireRedirectResult: true });
    expect(getIdentity()).toBeNull();
    expect(assign).not.toHaveBeenCalled();
    expect(handoff).toHaveBeenLastCalledWith(
      IDENTITY,
      { authRequestId: REQUEST, userId: "user-1", sessionId: "session-1" },
      expect.any(Function),
    );
    expect(screen.getByText("handing over")).toBeTruthy();
    // The success waits for the app to have the session, and names the social method picked.
    expect(tracker.loginSuccess).not.toHaveBeenCalled();
    const onHandedOff = handoff.mock.lastCall![2];
    onHandedOff();
    expect(tracker.loginSuccess).toHaveBeenCalledWith(IDENTITY.signer, "web2", "apple");
  });

  it("goes back to the mobile sign-in for the same request when the player cancelled or the return isn't this tab's", async () => {
    at(`?error=access_denied&state=${encodeURIComponent(mobileState())}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" mobileHandoff={() => null} />);
    });
    expect(replace).toHaveBeenCalledWith(`/auth/mobile?authRequestId=${REQUEST}&u=user-1&s=session-1`);
    expect(finish).not.toHaveBeenCalled();
  });

  it("finishes nothing for a return whose request id is damaged", async () => {
    at(`?state=${encodeURIComponent(mobileState({ authRequestId: "not-a-uuid" }))}`);
    const handoff = vi.fn(() => <p>handing over</p>);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" mobileHandoff={handoff} />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(handoff).not.toHaveBeenCalled();
    expect(screen.getByTestId("connection-error-detail").textContent).toMatch(/damaged/);
  });

  it("finishes nothing inside another page's frame", async () => {
    at(`?state=${encodeURIComponent(mobileState())}`);
    vi.stubGlobal("top", {});
    const handoff = vi.fn(() => <p>handing over</p>);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" mobileHandoff={handoff} />);
    });
    expect(finish).not.toHaveBeenCalled();
    expect(handoff).not.toHaveBeenCalled();
    expect(screen.getByTestId("connection-error-detail").textContent).toMatch(/its own tab/);
  });

  it("is the site's own sign-in where the route offers no mobile view", async () => {
    finish.mockResolvedValueOnce(IDENTITY);
    at(`?state=${encodeURIComponent(mobileState())}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(finish).toHaveBeenCalledWith("pk_example123");
    expect(getIdentity()?.signer).toBe(SIGNER);
  });

  it("attributes the OAuth state referrer before navigating on web sign-in", async () => {
    const inviter = "0xabcdef0123456789abcdef0123456789abcdef01";
    finish.mockResolvedValueOnce(IDENTITY);
    const withInviter = btoa(
      JSON.stringify({ customData: JSON.stringify({ redirectTo: "/download", nonce: NONCE, referrer: inviter }) }),
    );
    at(`?state=${encodeURIComponent(withInviter)}`);
    await act(async () => {
      render(<MagicCallback magicApiKey="pk_example123" />);
    });
    expect(attribute).toHaveBeenCalledWith(IDENTITY, inviter);
    expect(assign).toHaveBeenCalledWith("/download");
  });
});
