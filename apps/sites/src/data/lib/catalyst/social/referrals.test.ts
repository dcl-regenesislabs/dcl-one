// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

const client = vi.hoisted(() => ({ signedGetJSON: vi.fn(), postJSON: vi.fn() }));
vi.mock("../client", async (original) => ({
  ...(await original<typeof import("../client")>()),
  signedGetJSON: client.signedGetJSON,
  postJSON: client.postJSON,
}));

import { readStoredReferrer, storeReferrer } from "@/core/lib/referrer";
import type { AuthIdentity } from "../../auth/types";
import { CatalystError } from "../client";
import { checkNoProfile } from "./profile";

import {
  attributeInvitedSignIn,
  classifyReferralFailure,
  fetchReferralProgress,
  nextReferralTier,
  REFERRAL_TIERS,
  referralInviteUrl,
  referralJourneyProgress,
} from "./referrals";

const identity: AuthIdentity = {
  signer: "0x4e9c4a2502fdf71e93ed8ed6ca9ddbd891d6f295",
  ephemeral: { address: `0x${"c".repeat(40)}`, privateKey: `0x${"12".repeat(32)}` },
  expiration: "2999-01-01T00:00:00.000Z",
  authChain: [],
};

afterEach(() => {
  vi.resetAllMocks();
  window.sessionStorage.clear();
  window.localStorage.clear();
});

describe("fetchReferralProgress", () => {
  it("signs the read for the member and maps the node's answer", async () => {
    client.signedGetJSON.mockResolvedValue({
      invitedUsersAccepted: 12,
      invitedUsersAcceptedViewed: 9,
      rewardImages: [
        { tier: 5, url: "https://rewards.example.org/jeans.png" },
        { tier: 10, url: "http://rewards.example.org/insecure.png" },
      ],
    });
    const signal = new AbortController().signal;

    const progress = await fetchReferralProgress(identity, { signal });

    expect(client.signedGetJSON).toHaveBeenCalledWith("/v1/referral-progress", { identity, signal });
    // A picture that is not https is left out, so the tier keeps its own.
    expect(progress).toEqual({
      accepted: 12,
      viewed: 9,
      rewardImages: { 5: "https://rewards.example.org/jeans.png" },
    });
  });

  it("refuses an answer without the counts", async () => {
    client.signedGetJSON.mockResolvedValue({ rewardImages: [] });

    await expect(fetchReferralProgress(identity)).rejects.toThrow();
  });
});

describe("referral tiers", () => {
  it("name the next tier until the last one is reached", () => {
    expect(nextReferralTier(0)?.invites).toBe(5);
    expect(nextReferralTier(5)?.invites).toBe(10);
    expect(nextReferralTier(99)?.invites).toBe(100);
    expect(nextReferralTier(100)).toBeNull();
  });

  it("fill the track from empty to full, reaching each tier at the centre of its column", () => {
    const count = REFERRAL_TIERS.length;
    expect(referralJourneyProgress(0)).toBe(0);
    REFERRAL_TIERS.slice(0, -1).forEach((tier, index) => {
      expect(referralJourneyProgress(tier.invites)).toBeCloseTo((index + 0.5) / count);
    });
    // Halfway between the 10 and 20 invite tiers is halfway between their columns.
    expect(referralJourneyProgress(15)).toBeCloseTo(2 / count);
    expect(referralJourneyProgress(100)).toBe(1);
    expect(referralJourneyProgress(250)).toBe(1);
  });

  it("never move the track back as friends join", () => {
    let previous = 0;
    for (let accepted = 0; accepted <= 110; accepted += 1) {
      const now = referralJourneyProgress(accepted);
      expect(now).toBeGreaterThanOrEqual(previous);
      previous = now;
    }
  });
});

describe("referralInviteUrl", () => {
  it("puts the handle after /invite on the site's origin", () => {
    expect(referralInviteUrl("https://example.org/", "0xabc")).toBe("https://example.org/invite/0xabc");
    expect(referralInviteUrl("https://example.org", "A Name")).toBe("https://example.org/invite/A%20Name");
  });
});

describe("attributeInvitedSignIn", () => {
  const INVITER = "0xabcdef0123456789abcdef0123456789abcdef01";
  const jsonResponse = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

  it("posts the referral only when the catalyst confirms no active profile entity and clears stored inviter", async () => {
    storeReferrer(INVITER);
    client.postJSON.mockResolvedValueOnce(undefined);
    const fetchImpl = vi.fn().mockResolvedValueOnce(jsonResponse(200, []));
    const mixed = "0xAbCdEf0123456789abcdef0123456789ABCDEF01";

    await expect(attributeInvitedSignIn(identity, mixed, { fetchImpl })).resolves.toBe(true);
    expect(client.postJSON).toHaveBeenCalledWith(
      "/v1/referral-progress",
      { referrer: INVITER },
      expect.objectContaining({ identity, method: "POST" }),
    );
    expect(readStoredReferrer()).toBeNull();
  });

  it("clears the stored inviter on final refusals (existing profile, self-referral, 4xx) and keeps it on transient errors", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    storeReferrer(INVITER);
    const existingFetch = vi.fn().mockResolvedValueOnce(jsonResponse(200, [{ id: "bafk" }]));
    await expect(attributeInvitedSignIn(identity, INVITER, { fetchImpl: existingFetch })).resolves.toBe(false);
    expect(readStoredReferrer()).toBeNull();

    storeReferrer(identity.signer);
    await expect(attributeInvitedSignIn(identity, identity.signer)).resolves.toBe(false);
    expect(readStoredReferrer()).toBeNull();

    storeReferrer(INVITER);
    client.postJSON.mockRejectedValueOnce(new CatalystError("already referred", "/v1/referral-progress", 400));
    await expect(
      attributeInvitedSignIn(identity, INVITER, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, [])) }),
    ).resolves.toBe(false);
    expect(readStoredReferrer()).toBeNull();

    // Transient errors keep the stored inviter for a later attempt.
    storeReferrer(INVITER);
    const errorFetch = vi.fn().mockResolvedValueOnce(jsonResponse(500, []));
    await expect(attributeInvitedSignIn(identity, INVITER, { fetchImpl: errorFetch })).resolves.toBe(false);
    expect(readStoredReferrer()).toBe(INVITER);

    client.postJSON.mockRejectedValueOnce(new CatalystError("rate limited", "/v1/referral-progress", 429));
    await expect(
      attributeInvitedSignIn(identity, INVITER, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, [])) }),
    ).resolves.toBe(false);
    expect(readStoredReferrer()).toBe(INVITER);

    client.postJSON.mockRejectedValueOnce(new Error("network down"));
    await expect(
      attributeInvitedSignIn(identity, INVITER, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, [])) }),
    ).resolves.toBe(false);
    expect(readStoredReferrer()).toBe(INVITER);

    warn.mockRestore();
  });

  it("classifies permanent 4xx as refused and retryable/network errors as transient", () => {
    expect(classifyReferralFailure(new CatalystError("bad request", "/v1/referral-progress", 400))).toBe("refused");
    expect(classifyReferralFailure(new CatalystError("forbidden", "/v1/referral-progress", 403))).toBe("refused");
    expect(classifyReferralFailure(new CatalystError("timeout", "/v1/referral-progress", 408))).toBe("transient");
    expect(classifyReferralFailure(new CatalystError("rate limited", "/v1/referral-progress", 429))).toBe("transient");
    expect(classifyReferralFailure(new CatalystError("server error", "/v1/referral-progress", 503))).toBe("transient");
    expect(classifyReferralFailure(new Error("network down"))).toBe("transient");
  });

  it("resolves false without throwing or clearing stored inviter when the 5 s deadline expires", async () => {
    vi.useFakeTimers();
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      storeReferrer(INVITER);
      const neverFetch = vi.fn((_url: RequestInfo | URL, _init?: RequestInit) => new Promise<Response>(() => {}));
      const attribution = attributeInvitedSignIn(identity, INVITER, { fetchImpl: neverFetch });
      await vi.advanceTimersByTimeAsync(5_000);
      await expect(attribution).resolves.toBe(false);
      expect(neverFetch.mock.calls[0][1]?.signal?.aborted).toBe(true);
      expect(readStoredReferrer()).toBe(INVITER);

      // The same deadline cancels a POST that never answers.
      client.postJSON.mockImplementationOnce(() => new Promise(() => {}));
      const post = attributeInvitedSignIn(identity, INVITER, {
        fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, [])),
      });
      await vi.advanceTimersByTimeAsync(5_000);
      await expect(post).resolves.toBe(false);
      expect(client.postJSON.mock.calls[0][2].signal.aborted).toBe(true);
      expect(readStoredReferrer()).toBe(INVITER);
    } finally {
      warn.mockRestore();
      vi.useRealTimers();
    }
  });
});

describe("checkNoProfile", () => {
  const jsonResponse = (status: number, body: string) =>
    new Response(body, { status, headers: { "content-type": "application/json" } });

  it("distinguishes empty, existing, and error responses and fails closed", async () => {
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, "[]")) })).resolves.toBe("new");
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, '[{"id":"1"}]')) })).resolves.toBe("existing");
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(503, "[]")) })).resolves.toBe("unknown");
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, "{}")) })).resolves.toBe("unknown");
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockResolvedValueOnce(jsonResponse(200, "not-json")) })).resolves.toBe("unknown");
    await expect(checkNoProfile(identity.signer, { fetchImpl: vi.fn().mockRejectedValueOnce(new Error("offline")) })).resolves.toBe("unknown");
    await expect(checkNoProfile("", { fetchImpl: vi.fn() })).resolves.toBe("unknown");
  });

  it("rethrows when aborted by the caller's own signal", async () => {
    const controller = new AbortController();
    controller.abort(new DOMException("aborted", "AbortError"));
    await expect(
      checkNoProfile(identity.signer, {
        signal: controller.signal,
        fetchImpl: vi.fn(() => new Promise<Response>(() => {})),
      }),
    ).rejects.toThrow();
  });
});
