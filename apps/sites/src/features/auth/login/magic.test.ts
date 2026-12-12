// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { recoverMessageAddress } from "viem";
import { privateKeyToAccount } from "viem/accounts";

import {
  claimMagicReturn,
  finishMagicSignIn,
  isConsumedSession,
  mobileSignInFromState,
  referrerFromState,
  returnFromState,
  socialMethodFromState,
  startMagicSignIn,
} from "./magic";
import { signInKindFor } from "@/data/lib/auth/signin-kind";

// A made-up account standing in for the wallet Magic holds, so its signatures can be checked for real.
const ACCOUNT = privateKeyToAccount(`0x${"56".repeat(32)}`);
const SIGNER = ACCOUNT.address;

const sdk = vi.hoisted(() => {
  const calls: { method: string; params?: unknown[] }[] = [];
  const state = {
    loggedIn: false,
    redirectResult: (async () => ({ oauth: { userInfo: { email: "jane.doe@example.com" } } })) as () => Promise<unknown>,
    accounts: [] as string[],
    keys: [] as string[],
    logout: 0,
    loginWithRedirect: [] as unknown[],
  };
  class Magic {
    constructor(key: string) {
      state.keys.push(key);
    }
    user = {
      isLoggedIn: async () => state.loggedIn,
      logout: async () => {
        state.logout++;
      },
    };
    oauth2 = {
      loginWithRedirect: async (config: unknown) => {
        state.loginWithRedirect.push(config);
      },
      getRedirectResult: () => state.redirectResult(),
    };
    rpcProvider = {
      request: async (req: { method: string; params?: unknown[] }) => {
        calls.push(req);
        if (req.method === "eth_accounts") return state.accounts;
        if (req.method === "personal_sign") return ACCOUNT.signMessage({ message: { raw: req.params![0] as `0x${string}` } });
        return null;
      },
    };
  }
  return { Magic, calls, state };
});
vi.mock("magic-sdk", () => ({ Magic: sdk.Magic }));
vi.mock("@magic-ext/oauth2", () => ({ OAuthExtension: class {} }));

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  sdk.calls.length = 0;
  Object.assign(sdk.state, { loggedIn: false, accounts: [SIGNER], keys: [], logout: 0, loginWithRedirect: [] });
  sdk.state.redirectResult = async () => ({ oauth: { userInfo: { email: "jane.doe@example.com" } } });
});
afterEach(() => localStorage.clear());

describe("social sign-in through Magic", () => {
  it("ends an earlier session, forgets earlier emails and sends the reader to the provider with the return path", async () => {
    sdk.state.loggedIn = true;
    localStorage.setItem("dcl_magic_user_email", "old@example.com");
    localStorage.setItem("dcl_thirdweb_user_email", "old@example.com");
    await startMagicSignIn("pk_example123", "x", "/shop?a=1");
    expect(sdk.state.keys).toEqual(["pk_example123"]);
    expect(sdk.state.logout).toBe(1);
    expect(localStorage.length).toBe(0);
    const nonce = sessionStorage.getItem("dcl:auth:magic-return");
    expect(nonce).toMatch(/^[0-9a-f]{32}$/);
    expect(sdk.state.loginWithRedirect).toEqual([
      {
        provider: "twitter",
        redirectURI: `${window.location.origin}/auth/callback`,
        customData: JSON.stringify({ redirectTo: "/shop?a=1", nonce, loginMethod: "x" }),
      },
    ]);
  });

  it("accepts the return of the sign-in this tab started, once, and no other", async () => {
    await startMagicSignIn("pk_example123", "google", "/shop");
    const customData = (sdk.state.loginWithRedirect[0] as { customData: string }).customData;
    const state = btoa(JSON.stringify({ customData }));
    const forged = btoa(JSON.stringify({ customData: JSON.stringify({ redirectTo: "/shop", nonce: "0".repeat(32) }) }));
    expect(claimMagicReturn(forged)).toBe(false);
    // A wrong guess uses the pending sign-in up too: it cannot be retried until it matches.
    expect(claimMagicReturn(state)).toBe(false);

    await startMagicSignIn("pk_example123", "google", "/shop");
    const fresh = btoa(JSON.stringify({ customData: (sdk.state.loginWithRedirect[1] as { customData: string }).customData }));
    expect(claimMagicReturn(fresh)).toBe(true);
    expect(claimMagicReturn(fresh)).toBe(false);
    expect(claimMagicReturn(null)).toBe(false);
  });

  it("carries a mobile app's sign-in through the provider, and reads it back from the callback's state", async () => {
    const mobile = { authRequestId: "123e4567-e89b-42d3-a456-426614174000", userId: "user-1", sessionId: null };
    await startMagicSignIn("pk_example123", "apple", "/auth/mobile", mobile);
    const customData = (sdk.state.loginWithRedirect[0] as { customData: string }).customData;
    expect(JSON.parse(customData)).toMatchObject({
      redirectTo: "/auth/mobile",
      isMobileFlow: true,
      authRequestId: mobile.authRequestId,
      mobileUserId: "user-1",
      mobileSessionId: null,
    });
    expect(mobileSignInFromState(btoa(JSON.stringify({ customData })))).toEqual(mobile);
    // The provider asks which account on a phone, as upstream's mobile sign-in does.
    expect((sdk.state.loginWithRedirect[0] as { loginHint?: string }).loginHint).toBe("");

    await startMagicSignIn("pk_example123", "apple", "/shop");
    const web = (sdk.state.loginWithRedirect[1] as { customData: string }).customData;
    expect(mobileSignInFromState(btoa(JSON.stringify({ customData: web })))).toBeNull();
  });

  it("recovers the social method the sign-in started with, and only a social option", async () => {
    await startMagicSignIn("pk_example123", "discord", "/shop");
    const customData = (sdk.state.loginWithRedirect[0] as { customData: string }).customData;
    expect(socialMethodFromState(btoa(JSON.stringify({ customData })))).toBe("discord");
    const forged = (loginMethod: unknown) => btoa(JSON.stringify({ customData: JSON.stringify({ loginMethod }) }));
    expect(socialMethodFromState(forged("metamask"))).toBeNull();
    expect(socialMethodFromState(forged({ name: "google" }))).toBeNull();
    expect(socialMethodFromState(null)).toBeNull();
  });

  it("recovers the return path from the callback's state, and nothing from a broken one", () => {
    const state = btoa(JSON.stringify({ customData: JSON.stringify({ redirectTo: "/shop?a=1" }) }));
    expect(returnFromState(state)).toBe("/shop?a=1");
    expect(returnFromState(null)).toBeNull();
    expect(returnFromState("%%%")).toBeNull();
    expect(returnFromState(btoa(JSON.stringify({ customData: "{}" })))).toBeNull();
  });

  it("carries a validated referrer in OAuth state and recovers it on return", async () => {
    const inviter = "0xAbCdEf0123456789abcdef0123456789ABCDEF01";
    await startMagicSignIn("pk_example123", "google", "/download", null, inviter);
    const customData = (sdk.state.loginWithRedirect[0] as { customData: string }).customData;
    expect(JSON.parse(customData)).toMatchObject({ referrer: inviter.toLowerCase() });
    expect(referrerFromState(btoa(JSON.stringify({ customData })))).toBe(inviter.toLowerCase());
    expect(referrerFromState(btoa(JSON.stringify({ customData: JSON.stringify({ referrer: "not-an-address" }) })))).toBeNull();
    expect(referrerFromState(null)).toBeNull();
    expect(referrerFromState("%%%")).toBeNull();
  });

  it("signs a month-long session with Magic's account and keeps the email for profile setup", async () => {
    const before = Date.now();
    const identity = await finishMagicSignIn("pk_example123");
    expect(identity.signer).toBe(SIGNER.toLowerCase());
    expect(identity.authChain[0]).toEqual({ type: "SIGNER", payload: SIGNER.toLowerCase(), signature: "" });
    const sign = sdk.calls.find((c) => c.method === "personal_sign")!;
    expect(sign.params![1]).toBe(SIGNER.toLowerCase());
    // The chain's signature recovers to the account over the chain's own message: what a catalyst checks.
    const link = identity.authChain[1]!;
    expect(link.payload).toContain("Decentraland Login");
    expect((await recoverMessageAddress({ message: link.payload, signature: link.signature as `0x${string}` })).toLowerCase()).toBe(
      SIGNER.toLowerCase(),
    );
    const days = (new Date(identity.expiration).getTime() - before) / 86_400_000;
    expect(days).toBeGreaterThan(29.99);
    expect(localStorage.getItem("dcl_magic_user_email")).toBe("jane.doe@example.com");
    // A social account through Magic is managed, whatever wallet extension the browser carries.
    expect(signInKindFor(SIGNER)).toBe("managed");
  });

  it("signs the session for as long as it is asked to: the mobile app's three months", async () => {
    const before = Date.now();
    const identity = await finishMagicSignIn("pk_example123", 90 * 86_400_000);
    const days = (new Date(identity.expiration).getTime() - before) / 86_400_000;
    expect(days).toBeGreaterThan(89.99);
    expect(days).toBeLessThan(90.01);
  });

  it("uses Magic's existing session when it skipped the OAuth check, and fails without an account", async () => {
    sdk.state.redirectResult = async () => {
      throw Object.assign(new Error("User is already logged in"), { code: -32600 });
    };
    expect((await finishMagicSignIn("pk_example123")).signer).toBe(SIGNER.toLowerCase());

    sdk.state.accounts = [];
    localStorage.clear();
    await expect(finishMagicSignIn("pk_example123")).rejects.toThrow("Could not connect to your account");
    // Magic holds a session even though nothing was signed: sign-out must still end it.
    expect(localStorage.getItem("dcl:auth:magic-session")).toBe("1");
  });

  it("refuses Magic's existing session for the mobile app's sign-in: only this return's own result counts", async () => {
    sdk.state.redirectResult = async () => {
      throw Object.assign(new Error("User is already logged in"), { code: -32600 });
    };
    await expect(finishMagicSignIn("pk_example123", 90 * 86_400_000, { requireRedirectResult: true })).rejects.toMatchObject({
      code: -32600,
    });
    expect(sdk.calls.some((c) => c.method === "personal_sign")).toBe(false);
  });

  it("refuses, for the mobile app's sign-in, a return that brings no OAuth result of its own", async () => {
    for (const result of [undefined, null, {}, { magic: {} }]) {
      sdk.state.redirectResult = async () => result as never;
      await expect(
        finishMagicSignIn("pk_example123", 90 * 86_400_000, { requireRedirectResult: true }),
        JSON.stringify(result),
      ).rejects.toThrow("didn't complete");
    }
    expect(sdk.calls.some((c) => c.method === "eth_accounts" || c.method === "personal_sign")).toBe(false);
  });

  it("passes any other provider failure on, and recognises a consumed OAuth session", async () => {
    sdk.state.redirectResult = async () => {
      throw Object.assign(new Error("PKCE missing"), { code: "MISSING_PKCE_METADATA" });
    };
    const err = await finishMagicSignIn("pk_example123").catch((e: unknown) => e);
    expect(isConsumedSession(err)).toBe(true);
    expect(isConsumedSession(new Error("other"))).toBe(false);
  });
});
