import { afterEach, describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";

import { notifyTip, TIP_FORWARD_PATH } from "./auth-tip-forward";

const TIPPER = "0x1234567890abcdef1234567890abcdef12345678";
const TX_HASH = `0x${"cd".repeat(32)}`;
const identity: AuthIdentity = {
  signer: TIPPER,
  ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
  expiration: new Date(Date.now() + 24 * 60 * 60 * 1000).toISOString(),
  authChain: [{ type: "SIGNER", payload: TIPPER, signature: "" }],
} as AuthIdentity;

afterEach(() => {
  vi.unstubAllGlobals();
});

function answers(...responses: Response[]) {
  const calls: Array<{ url: string; init: RequestInit }> = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return responses.shift() ?? new Response("{}", { status: 200 });
    }),
  );
  return calls;
}

const json = (body: unknown, status: number, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", ...headers } });

describe("notifyTip", () => {
  it("lets go of an accepted forward's unread body", async () => {
    const accepted = json({ ok: true }, 200);
    const cancel = vi.spyOn(accepted.body!, "cancel");
    answers(accepted);
    expect(await notifyTip(identity, TX_HASH)).toBe("notified");
    expect(cancel).toHaveBeenCalledOnce();
  });

  it("refuses at once, rather than retry for minutes, with a session that has expired", async () => {
    const calls = answers();
    // A clock of the test's own, moved only by the waits, so a retry loop ends at its deadline.
    let clock = Date.now();
    const sleep = vi.fn(async (ms: number) => {
      clock += ms;
    });
    const expired = { ...identity, expiration: new Date(Date.now() - 1_000).toISOString() } as AuthIdentity;
    expect(await notifyTip(expired, TX_HASH, { sleep, now: () => clock })).toBe("refused");
    expect(sleep).not.toHaveBeenCalled();
    expect(calls).toHaveLength(0);
  });

  it("posts the relayed hash to the node's tip forward, signed by the tipper", async () => {
    const calls = answers(json({ ok: true }, 200));
    expect(await notifyTip(identity, TX_HASH)).toBe("notified");
    expect(calls).toHaveLength(1);
    expect(calls[0].url).toBe(TIP_FORWARD_PATH);
    expect(calls[0].init.method).toBe("POST");
    expect(JSON.parse(String(calls[0].init.body))).toEqual({ type: "tip-received", transactionHash: TX_HASH });
    const headers = new Headers(calls[0].init.headers);
    expect(headers.get("x-identity-auth-chain-0")).toContain(TIPPER);
    expect(headers.get("x-identity-timestamp")).toMatch(/^\d+$/);
  });

  it("asks again after a retryable answer, no sooner than the node asked", async () => {
    answers(json({ error: "rate limit exceeded" }, 429, { "retry-after": "30" }), json({ ok: true }, 200));
    const sleep = vi.fn(async () => {});
    expect(await notifyTip(identity, TX_HASH, { sleep })).toBe("notified");
    expect(sleep).toHaveBeenCalledWith(30_000);
  });

  it("stops at a node with no tip index, and at a refusal", async () => {
    answers(json({ code: "tip-index-unavailable" }, 503));
    expect(await notifyTip(identity, TX_HASH, { sleep: async () => {} })).toBe("unavailable");
    answers(json({ error: "not the tipper" }, 401));
    expect(await notifyTip(identity, TX_HASH, { sleep: async () => {} })).toBe("refused");
  });

  it("never throws, even when nothing answers", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        throw new TypeError("Failed to fetch");
      }),
    );
    let clock = 0;
    const outcome = await notifyTip(identity, TX_HASH, {
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
    });
    expect(outcome).toBe("gave-up");
  });
});
