import { encodeAbiParameters, getAddress } from "viem";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AuthIdentity } from "@/data/lib/auth/types";

import {
  approximateChargeBounds,
  fetchAuthorizedCharge,
  manaWeiToUsdWei,
  readManaUsdRate,
  verifyCharge,
  type AuthorizedChargeResult,
} from "./auth-credits-pricing";
import { POLYGON, type RpcCall } from "./auth-relay-contracts";

const BUYER = "0x1234567890abcdef1234567890abcdef12345678";
const SALT = `0x${"5a".repeat(32)}`;
const identity = {
  signer: BUYER,
  ephemeral: { address: "0x2222222222222222222222222222222222222222", privateKey: `0x${"11".repeat(32)}` },
  expiration: new Date(Date.now() + 24 * 60 * 60 * 1000).toISOString(),
  authChain: [{ type: "SIGNER", payload: BUYER, signature: "" }],
} as AuthIdentity;

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("approximateChargeBounds", () => {
  it("brackets the price at the rate, 2% each way, in whole credits", () => {
    // 10 MANA at $0.25 is $2.50: 25 credits; 2% down is $2.45 (25 credits), 2% up $2.55 (26).
    const rate = { rate: 25_000_000n, decimals: 8 };
    expect(manaWeiToUsdWei(10n ** 19n, rate)).toBe(25n * 10n ** 17n);
    expect(approximateChargeBounds(10n ** 19n, rate)).toEqual({ minCents: 250n, maxCents: 260n });
  });
});

describe("verifyCharge", () => {
  const found = (cents: number, lines = 1, status = "pending"): AuthorizedChargeResult => ({
    status: "found",
    charge: { cents, lines, status },
  });

  it("verifies a pending single-line whole-credit charge within the bounds", () => {
    expect(verifyCharge(found(50), 50n, 50n)).toBe("verified");
    expect(verifyCharge(found(260), 250n, 260n)).toBe("verified");
  });

  it("verifies nothing else", () => {
    expect(verifyCharge({ status: "unavailable" }, 50n, 50n)).toBe("unavailable");
    expect(verifyCharge({ status: "not_found" }, 50n, 50n)).toBe("not_found");
    expect(verifyCharge(found(50, 1, "settled"), 50n, 50n)).toBe("not_pending");
    expect(verifyCharge(found(50, 2), 50n, 50n)).toBe("grouped");
    expect(verifyCharge(found(60), 50n, 50n)).toBe("mismatch");
    expect(verifyCharge(found(55), 50n, 60n), "not a whole credit").toBe("mismatch");
    expect(verifyCharge(found(0), 0n, 10n), "nothing").toBe("mismatch");
  });
});

describe("fetchAuthorizedCharge", () => {
  it("asks at the legacy alias on a node that serves the Shop API in legacy mode", async () => {
    vi.stubGlobal("window", { __SHOP_API_MODE__: "legacy" });
    const calls: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        calls.push(url);
        return new Response(JSON.stringify({ usdCents: 50, lines: 1, status: "pending" }), { status: 200 });
      }),
    );
    expect((await fetchAuthorizedCharge(SALT, identity)).status).toBe("found");
    expect(calls).toEqual([`/credits/credits/authorize/${SALT}`]);
  });

  const answer = (response: Response | Error) => {
    const calls: Array<{ url: string; init: RequestInit }> = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string, init: RequestInit) => {
        calls.push({ url, init });
        if (response instanceof Error) throw response;
        return response;
      }),
    );
    return calls;
  };
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

  it("asks the node's ledger for the salt, signed as the buyer", async () => {
    const calls = answer(json({ usdCents: 50, lines: 1, status: "pending" }));
    expect(await fetchAuthorizedCharge(SALT, identity)).toEqual({ status: "found", charge: { cents: 50, lines: 1, status: "pending" } });
    // The route the node serves the charge at (ENDPOINTS.creditAuthorizationCharge), signed for that path.
    expect(calls[0].url).toBe(`/shop-api/v1/credit-authorizations/${SALT}`);
    expect(
      [...new Headers(calls[0].init.headers).entries()].some(
        ([name, value]) => name.startsWith("x-identity-auth-chain-") && value.includes(`get:/shop-api/v1/credit-authorizations/${SALT}`),
      ),
    ).toBe(true);
    expect(calls[0].init.method).toBe("GET");
    expect(new Headers(calls[0].init.headers).get("x-identity-auth-chain-0")).toContain(BUYER);
  });

  it("tells a verdict from no answer", async () => {
    answer(json({ error: "not found" }, 404));
    expect(await fetchAuthorizedCharge(SALT, identity)).toEqual({ status: "not_found" });
    for (const response of [
      json({}, 503),
      json({ usdCents: 2 ** 53, lines: 1, status: "pending" }),
      json({ usdCents: -1, lines: 1, status: "pending" }),
      json({ usdCents: 50, lines: 0, status: "pending" }),
      json({ usdCents: "50", lines: 1, status: "pending" }),
      new Response("not json"),
      new TypeError("Failed to fetch"),
    ]) {
      answer(response);
      expect(await fetchAuthorizedCharge(SALT, identity)).toEqual({ status: "unavailable" });
    }
  });
});

describe("readManaUsdRate", () => {
  const AGGREGATOR = "0x00000000000000000000000000000000000a99e9";
  const NOW = 1_800_000_000_000;
  const feed = (round: { roundId?: bigint; answer?: bigint; updatedAt?: bigint; answeredInRound?: bigint } = {}): RpcCall =>
    vi.fn(async (_chainId: number, _method: string, params: unknown[]) => {
      const { data } = params[0] as { to: string; data: string };
      if (data === "0x05dec3e4") return encodeAbiParameters([{ type: "address" }], [AGGREGATOR]);
      if (data === "0x313ce567") return encodeAbiParameters([{ type: "uint8" }], [8]);
      if (data !== "0xfeaf968c") throw new Error(`unexpected call ${data}`);
      return encodeAbiParameters(
        [{ type: "uint80" }, { type: "int256" }, { type: "uint256" }, { type: "uint256" }, { type: "uint80" }],
        [round.roundId ?? 10n, round.answer ?? 25_000_000n, 0n, round.updatedAt ?? BigInt(NOW / 1000 - 60), round.answeredInRound ?? 10n],
      );
    });

  it("reads the marketplace's own feed through Decentraland's RPC", async () => {
    const rpc = feed();
    expect(await readManaUsdRate(POLYGON, rpc, NOW)).toEqual({ rate: 25_000_000n, decimals: 8 });
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_call", [
      { to: "0xa40b1d129b8906888720686f3a01921ddf37716f", data: "0x05dec3e4" },
      "latest",
    ]);
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_call", [{ to: getAddress(AGGREGATOR), data: "0xfeaf968c" }, "latest"]);
  });

  it("refuses a round it can't stand behind", async () => {
    await expect(readManaUsdRate(POLYGON, feed({ answeredInRound: 9n }), NOW)).rejects.toThrow(/incomplete/);
    await expect(readManaUsdRate(POLYGON, feed({ answer: 0n }), NOW)).rejects.toThrow(/not positive/);
    await expect(readManaUsdRate(POLYGON, feed({ updatedAt: BigInt(NOW / 1000 - 25 * 3600) }), NOW)).rejects.toThrow(/old/);
    await expect(readManaUsdRate(POLYGON, feed({ updatedAt: BigInt(NOW / 1000 + 600) }), NOW)).rejects.toThrow(/future/);
  });
});
