import { describe, expect, it, vi } from "vitest";

vi.mock("@/data/lib/auth/sign-in-flags.server", () => ({ signInLayoutVariant: async () => null }));

import { headers as callbackHeaders, loader as callbackLoader } from "./auth.callback";
import { headers, loader, mobileBffFor } from "./auth.mobile";

describe("/auth/mobile's document", () => {
  it("is never cached and never framed: it signs a session for an app", () => {
    expect(headers()).toEqual({
      "Cache-Control": "no-store",
      "Content-Security-Policy": "frame-ancestors 'none'",
      "X-Frame-Options": "DENY",
    });
  });
});

describe("/auth/callback's document", () => {
  it("is never framed either: a mobile app's social sign-in confirms its handoff there", () => {
    expect(callbackHeaders()).toEqual({
      "Cache-Control": "no-store",
      "Content-Security-Policy": "frame-ancestors 'none'",
      "X-Frame-Options": "DENY",
    });
  });
});

describe("mobileBffFor", () => {
  it("uses the BFF of the Decentraland environment the host belongs to, or the configured one", () => {
    expect(mobileBffFor("decentraland.org", undefined)).toBe("https://mobile-bff.decentraland.org");
    expect(mobileBffFor("auth.decentraland.zone", "")).toBe("https://mobile-bff.decentraland.zone");
    expect(mobileBffFor("decentraland.today:443", undefined)).toBe("https://mobile-bff.decentraland.today");
    expect(mobileBffFor("dcl.dev", " https://bff.example/ ")).toBe("https://bff.example");
  });

  it("has none on any other host without configuration, so staging never reaches production's", () => {
    for (const host of ["dcl.dev", "staging.example.org", "localhost:5173", "notdecentraland.org"]) {
      expect(mobileBffFor(host, undefined)).toBeNull();
    }
  });
});

describe("where a mobile sign-in posts its session", () => {
  it("is the relay on the site's own origin, for the app's page and its social return, in every environment", async () => {
    vi.stubEnv("AUTH_API_URL", "");
    try {
      for (const host of ["decentraland.org", "decentraland.zone", "dcl.dev"]) {
        const page = new Request(`https://${host}/auth/mobile?authRequestId=123e4567-e89b-42d3-a456-426614174000`);
        const back = new Request(`https://${host}/auth/callback?state=x`);
        const args = (request: Request) => ({ request, params: {}, context: {} }) as never;
        expect((await loader(args(page))).authApiUrl, host).toBe("/auth-api");
        expect(callbackLoader(args(back)).authApiUrl, host).toBe("/auth-api");
      }
    } finally {
      vi.unstubAllEnvs();
    }
  });
});
