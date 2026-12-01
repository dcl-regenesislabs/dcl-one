// from: auth@e081cc6:src/components/Pages/RequestPage/creditsPricing.ts (approximateChargeBounds, the 2% tolerance),
//       authorizedCharge.ts (fetchAuthorizedCharge, verifyAuthorizedCharge, verifyApproximateCharge),
//       utils.ts (readManaUsdRate: the marketplace's own feed, the staleness and skew limits).
// decentraland/auth is Apache-2.0.
// What a purchase actually takes from the Credits balance, proved before a price goes on screen. The bytes prove what
// the item costs; the balance loses what the ledger recorded against the credit's salt when it was authorized, from a
// price the client supplied. The salt is in the signed payload, so the charge is read by it (`GET
// /shop-api/v1/credit-authorizations/{salt}`, the node's credits module) and must agree with the signed price: exactly
// for a USD-pegged one, within the feed's movement for a MANA one. Anything else, a ledger or a feed that can't answer
// included, shows no price at all.
import { decodeFunctionResult, encodeFunctionData } from "viem";

import { ENDPOINTS } from "@shop/api/endpoints";

import { shopEndpointPath } from "@/data/lib/account/credits";
import { signedFetch } from "@/data/lib/auth/signer";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { ContractName, getContract } from "@/data/lib/creators/chain/contracts";
import { checkManaUsdRound, type RoundData } from "@/data/lib/creators/manaRate";

import { MANA_USD_AGGREGATOR_ABI, MANA_USD_AGGREGATOR_GETTER_ABI } from "./auth-credits-abis";
import { CENTS_PER_CREDIT, toCredits } from "./auth-credits-purchase";
import type { RpcCall } from "./auth-relay-contracts";

/** USD per MANA, scaled by 10^decimals, as the aggregator reports it. */
export type ManaUsdRate = { rate: bigint; decimals: number };

const TOLERANCE_BPS = 200n;
const BPS = 10_000n;
// The feed's heartbeat: a round older than a day isn't priced against. The Creators' sale hint (manaRate.ts) allows an
// hour more.
const MAX_STALENESS_SECONDS = 24 * 60 * 60;

export function manaWeiToUsdWei(manaWei: bigint, { rate, decimals }: ManaUsdRate): bigint {
  return (manaWei * rate) / 10n ** BigInt(decimals);
}

/**
 * The charges, in cents, that are this MANA price quoted a moment earlier: converted at `rate`, moved down and up by 2%
 * (the headroom credits-server adds for the same movement), each rounded to a whole credit as the charge is.
 */
export function approximateChargeBounds(manaWei: bigint, rate: ManaUsdRate): { minCents: bigint; maxCents: bigint } {
  const usdWei = manaWeiToUsdWei(manaWei, rate);
  const low = (usdWei * (BPS - TOLERANCE_BPS)) / BPS;
  const high = (usdWei * (BPS + TOLERANCE_BPS) + BPS - 1n) / BPS;
  return { minCents: toCredits(low) * CENTS_PER_CREDIT, maxCents: toCredits(high) * CENTS_PER_CREDIT };
}

function word(result: unknown): `0x${string}` {
  if (typeof result !== "string" || !/^0x[0-9a-fA-F]*$/.test(result)) throw new Error("The RPC gave no data");
  return result as `0x${string}`;
}

/**
 * The live MANA/USD rate on `chainId`, from the aggregator the off-chain marketplace converts prices with (V2's
 * `manaUsdAggregator()`), through Decentraland's RPC. Throws on an incomplete, non-positive, stale or future round
 * (checkManaUsdRound). A verdict it doesn't know is refused too.
 */
export async function readManaUsdRate(chainId: number, rpc: RpcCall, nowMs: number = Date.now()): Promise<ManaUsdRate> {
  const marketplace = getContract(ContractName.OffChainMarketplaceV2, chainId).address;
  const call = async <T>(to: string, abi: typeof MANA_USD_AGGREGATOR_ABI | typeof MANA_USD_AGGREGATOR_GETTER_ABI, functionName: string) =>
    decodeFunctionResult({
      abi,
      functionName,
      data: word(await rpc(chainId, "eth_call", [{ to, data: encodeFunctionData({ abi, functionName } as never) }, "latest"])),
    } as never) as T;
  const aggregator = await call<string>(marketplace, MANA_USD_AGGREGATOR_GETTER_ABI, "manaUsdAggregator");
  const [decimals, round] = await Promise.all([
    call<number>(aggregator, MANA_USD_AGGREGATOR_ABI, "decimals"),
    call<RoundData>(aggregator, MANA_USD_AGGREGATOR_ABI, "latestRoundData"),
  ]);
  const { verdict, ageSeconds } = checkManaUsdRound(round, nowMs, MAX_STALENESS_SECONDS);
  switch (verdict) {
    case "fresh":
      return { rate: round[1], decimals: Number(decimals) };
    case "incomplete":
      throw new Error("The MANA/USD round is incomplete");
    case "not_positive":
      throw new Error("The MANA/USD rate is not positive");
    case "stale":
      throw new Error(`The MANA/USD rate is ${ageSeconds}s old`);
    case "future":
      throw new Error(`The MANA/USD round is dated ${-ageSeconds}s in the future`);
    default: {
      const unknown: never = verdict;
      throw new Error(`The MANA/USD round got a verdict this page doesn't price against: ${String(unknown)}`);
    }
  }
}

/** What a credit debits, summed over every line its salt settles. */
export type AuthorizedCharge = { cents: number; lines: number; status: string };
/** Three-valued: a ledger that can't answer is neither a zero charge nor a matching one. */
export type AuthorizedChargeResult = { status: "found"; charge: AuthorizedCharge } | { status: "not_found" } | { status: "unavailable" };

const MAX_AUTHORIZATION_BYTES = 8 * 1024;
const LOOKUP_TIMEOUT_MS = 10_000;

/** Asks the node's credits ledger, signed as the buyer (it answers only for them), what the credit under `salt` debits. */
export async function fetchAuthorizedCharge(salt: string, identity: AuthIdentity): Promise<AuthorizedChargeResult> {
  let res: Response;
  try {
    res = await signedFetch(identity, shopEndpointPath(ENDPOINTS.creditAuthorizationCharge, { salt }), {
      method: "GET",
      signal: AbortSignal.timeout(LOOKUP_TIMEOUT_MS),
    });
  } catch {
    return { status: "unavailable" };
  }
  if (res.status === 404) {
    await res.body?.cancel().catch(() => undefined);
    return { status: "not_found" };
  }
  if (!res.ok || Number(res.headers.get("content-length") ?? 0) > MAX_AUTHORIZATION_BYTES) {
    await res.body?.cancel().catch(() => undefined);
    return { status: "unavailable" };
  }
  let body: unknown;
  try {
    const text = await res.text();
    if (text.length > MAX_AUTHORIZATION_BYTES) return { status: "unavailable" };
    body = JSON.parse(text);
  } catch {
    return { status: "unavailable" };
  }
  const { usdCents, lines, status } = (body ?? {}) as Record<string, unknown>;
  // Safe integers only: past 2^53 JSON has already rounded the number, and it no longer means what it says.
  if (
    typeof usdCents !== "number" ||
    !Number.isSafeInteger(usdCents) ||
    usdCents < 0 ||
    typeof lines !== "number" ||
    !Number.isSafeInteger(lines) ||
    lines < 1 ||
    typeof status !== "string"
  ) {
    return { status: "unavailable" };
  }
  return { status: "found", charge: { cents: usdCents, lines, status } };
}

export type ChargeVerdict = "verified" | "unavailable" | "not_found" | "not_pending" | "grouped" | "mismatch";

/**
 * Whether the charge is this purchase's: it exists, is still pending, settles this one line only, is a whole number of
 * credits (at least one), and lies within [minCents, maxCents]: exactly the price for a USD-pegged one.
 */
export function verifyCharge(result: AuthorizedChargeResult, minCents: bigint, maxCents: bigint): ChargeVerdict {
  if (result.status !== "found") return result.status;
  const { charge } = result;
  if (charge.status !== "pending") return "not_pending";
  if (charge.lines !== 1) return "grouped";
  const cents = BigInt(charge.cents);
  if (cents === 0n || cents % CENTS_PER_CREDIT !== 0n) return "mismatch";
  return cents >= minCents && cents <= maxCents ? "verified" : "mismatch";
}
