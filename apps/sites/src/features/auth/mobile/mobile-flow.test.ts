import { describe, expect, it } from "vitest";

import {
  MOBILE_IDENTITY_MS,
  mobileCustomData,
  mobilePath,
  mobileProvider,
  mobileSignInFrom,
  mobileSignInFromCustomData,
} from "./mobile-flow";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";

describe("mobileProvider", () => {
  it("names the app's provider as the sign-in option to start, in any spelling the app uses", () => {
    expect(mobileProvider("google")).toBe("google");
    expect(mobileProvider(" Apple ")).toBe("apple");
    expect(mobileProvider("twitter")).toBe("x");
    expect(mobileProvider("x")).toBe("x");
    expect(mobileProvider("walletconnect")).toBe("wallet-connect");
    expect(mobileProvider("wallet_connect")).toBe("wallet-connect");
    expect(mobileProvider("METAMASK")).toBe("metamask");
  });

  it("starts nothing for email (its code is typed on the page), an option the app doesn't offer, or none", () => {
    for (const value of ["email", "coinbase", "fortmatic", "nope", "", null]) expect(mobileProvider(value)).toBeNull();
  });
});

describe("mobileSignInFrom", () => {
  it("keeps the request id exactly as received when it is a UUID v4, and the app's user and session", () => {
    const upper = REQUEST.toUpperCase();
    expect(mobileSignInFrom(new URLSearchParams(`authRequestId=${upper}&u=user-1&s=session-1`))).toEqual({
      authRequestId: upper,
      userId: "user-1",
      sessionId: "session-1",
    });
    expect(mobileSignInFrom(new URLSearchParams(`u=${"a".repeat(129)}&s=${"b".repeat(128)}`))).toEqual({
      authRequestId: null,
      userId: null,
      sessionId: "b".repeat(128),
    });
  });

  it("refuses a link whose request id is there but isn't one, and keeps an absent one as the legacy unbound sign-in", () => {
    expect(mobileSignInFrom(new URLSearchParams("authRequestId=not-a-uuid&u=user-1"))).toBeNull();
    expect(mobileSignInFrom(new URLSearchParams("authRequestId="))).toBeNull();
    expect(mobileSignInFrom(new URLSearchParams("authRequestId=123e4567-e89b-12d3-a456-426614174000"))).toBeNull();
    expect(mobileSignInFrom(new URLSearchParams("u=user-1"))).toEqual({ authRequestId: null, userId: "user-1", sessionId: null });
  });
});

describe("the mobile sign-in through Magic's state", () => {
  it("travels in upstream's customData fields and comes back the same", () => {
    const signIn = { authRequestId: REQUEST, userId: "user-1", sessionId: null };
    const data = mobileCustomData(signIn);
    expect(data).toEqual({ isMobileFlow: true, authRequestId: REQUEST, mobileUserId: "user-1", mobileSessionId: null });
    expect(mobileSignInFromCustomData(JSON.parse(JSON.stringify({ redirectTo: "/", ...data })))).toEqual(signIn);
  });

  it("is no mobile sign-in without the flag, and drops a request id that isn't a UUID v4", () => {
    expect(mobileSignInFromCustomData({ redirectTo: "/" })).toBeNull();
    expect(mobileSignInFromCustomData(null)).toBeNull();
    expect(mobileSignInFromCustomData({ isMobileFlow: "true" })).toBeNull();
    expect(mobileSignInFromCustomData({ isMobileFlow: true, authRequestId: "x" })).toBe("malformed");
    expect(mobileSignInFromCustomData({ isMobileFlow: true, authRequestId: "" })).toBe("malformed");
    expect(mobileSignInFromCustomData({ isMobileFlow: true, authRequestId: 7 })).toBe("malformed");
    expect(mobileSignInFromCustomData({ isMobileFlow: true, authRequestId: null })).toEqual({
      authRequestId: null,
      userId: null,
      sessionId: null,
    });
  });
});

describe("mobilePath", () => {
  it("starts the same request's sign-in again", () => {
    expect(mobilePath({ authRequestId: REQUEST, userId: "user-1", sessionId: "session-1" })).toBe(
      `/auth/mobile?authRequestId=${REQUEST}&u=user-1&s=session-1`,
    );
    expect(mobilePath({ authRequestId: null, userId: null, sessionId: null })).toBe("/auth/mobile");
  });
});

it("signs the app's session for three months", () => {
  expect(MOBILE_IDENTITY_MS).toBe(90 * 24 * 60 * 60 * 1000);
});
