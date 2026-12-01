import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { page } from "@/core/lib/telemetry/track";

import { referralUrl } from "./referral-url";

// The sign-in an invite opens carries the inviter's wallet twice (`referrer`, and inside `redirectTo`), and the invite
// page it comes from has it in its path. The auth source must send none of it.
const INVITER = "0x9f2c4a2502fdf71e93ed8ed6ca9ddbd891d6f2aa";
const VISITOR = "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295";

let bodies: Array<Record<string, any>>;

function at(pathAndSearch: string, referrer: string) {
  const url = new URL(pathAndSearch, "https://decentraland.example");
  vi.stubGlobal("window", {
    location: { href: url.href, pathname: url.pathname, search: url.search },
    __DCL_PUBLIC__: { SEGMENT_WRITE_KEY: "sites-key", AUTH_SEGMENT_WRITE_KEY: "auth-key" },
  });
  vi.stubGlobal("document", { referrer, title: "Sign in" });
  vi.stubGlobal("navigator", { userAgent: "Mozilla/5.0 (Macintosh) AppleWebKit/537.36 Chrome/131 Safari/537.36", language: "en" });
}

beforeEach(() => {
  bodies = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (_url: string, init: RequestInit) => {
      bodies.push(JSON.parse(String(init.body)));
      return new Response(null, { status: 200 });
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

const PAGE = {
  url: "https://decentraland.example/auth/login",
  path: "/auth/login",
  referrer: "https://decentraland.example",
  search: "",
  title: "",
};

describe("the auth source on an invite's sign-in", () => {
  it("sends the route and the anonymous id, and neither the inviter's wallet nor the visitor's", () => {
    const signIn = referralUrl(INVITER);
    expect(signIn).toContain(INVITER);
    at(signIn, `https://decentraland.example/invite/${INVITER}`);
    page("/auth/login", {}, { sid: "sid-1", source: "auth", userId: VISITOR });
    expect(bodies).toHaveLength(1);
    const [body] = bodies;
    const raw = JSON.stringify(body).toLowerCase();
    expect(raw).not.toContain(INVITER.slice(2));
    expect(raw).not.toContain(VISITOR.slice(2));
    expect(raw).not.toContain("redirectto");
    expect(body).toMatchObject({ type: "page", name: "/auth/login", anonymousId: "sid-1", writeKey: "auth-key", properties: PAGE });
    expect(body.userId).toBeUndefined();
    expect(body.context.page).toEqual(PAGE);
    expect(body.context.campaign).toBeUndefined();
  });

  it("sends no e-mail that rides in the URL, the redirect or the referrer", () => {
    const email = "jane.doe@example.com";
    at(
      `/auth/login?email=${encodeURIComponent(email)}&redirectTo=${encodeURIComponent(`/download?email=${email}`)}&utm_source=${encodeURIComponent(email)}`,
      `https://mail.example/inbox?to=${encodeURIComponent(email)}`,
    );
    page("/auth/login", {}, { sid: "sid-1", source: "auth" });
    const [body] = bodies;
    expect(JSON.stringify(body)).not.toContain("jane.doe");
    expect(body.context.page).toEqual({ ...PAGE, referrer: "https://mail.example" });
    expect(body.context.campaign).toBeUndefined();
  });
});
