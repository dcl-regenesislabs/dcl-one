// from: auth@e081cc6:src/components/Pages/RequestPage/RequestPage.tsx (the relayed branch of the approval: the reviewed
//       contract at the address the request calls, sendMetaTransaction through META_TRANSACTION_SERVER_URL/v1),
//       src/shared/auth/signerBoundProvider.ts (the reviewed signer, checked again before the signature).
// decentraland/auth is Apache-2.0.
// Sends a reviewed relayed call: the reviewing account signs the MetaTransaction and Decentraland's relayer submits it,
// paying the gas. The signature is asked for the reviewed bytes only, and the nonce and the account's code are read on
// the relay chain through Decentraland's RPC, not the wallet's, which may be on another chain.
import type { Eip1193Provider } from "@/data/lib/auth/wallet";
import { sendMetaTransaction } from "@/data/lib/creators/chain/metaTransaction";

import type { RpcCall } from "./auth-relay-contracts";
import type { LoadResult } from "./auth-request-recovery";
import type { TransactionRoute } from "./auth-request-route";

/** The node's own relayer (transactions-api), on the page's origin. */
export const RELAYER_URL = "/transactions-api/v1";

/**
 * Names the approval request a relayed call answers. The node's relay then claims the request for the call before it
 * sends anything, so of the posts for one request, from any device, at most one is sent.
 */
export const AUTH_REQUEST_ID_HEADER = "X-Auth-Request-Id";

/** The relay's answer when another post holds the request's claim and its call is still being sent. */
export const RELAY_IN_FLIGHT = "relay_in_flight";
/** The relay's answer when the request was answered without a relayed call: nothing was sent (`not_sent`). */
export const REQUEST_ANSWERED = "request_answered";

/**
 * How long the relayer has to answer a posted call before its outcome is unknown. The node's relay waits up to two
 * minutes for its relayer to broadcast (150 status checks, 800 ms apart), and answers then: this leaves it room.
 */
export const RELAY_POST_DEADLINE_MS = 150_000;

export type RelayDeps = {
  /** The reviewing account's provider: a browser wallet, or the page's own signer for an email or social account. */
  provider: Eip1193Provider;
  rpc: RpcCall;
  /** Checked right before the signature: throws when the review no longer holds (expired, replaced, another account). */
  beforeSign: () => void | Promise<void>;
  /**
   * Run once the signature is in hand, before the signed call goes to the relayer: throws, or rejects, to keep it from
   * being sent (the approval was cancelled, or another page submitted the request). The post follows in the same turn
   * it settles; from then on the call is submitted and may land whatever happens next, so nothing can take it back.
   */
  onSigned?: () => void | Promise<void>;
  relayerUrl?: string;
  /** The relayer's deadline to answer, from the post (RELAY_POST_DEADLINE_MS). */
  postTimeoutMs?: number;
  /** The approval request the call answers, named to the relayer (AUTH_REQUEST_ID_HEADER). */
  requestId?: string;
};

const UINT256_WORD_RE = /^0x[0-9a-fA-F]{64}$/;

/**
 * The account's nonce as `getNonce` answered it: exactly one ABI-encoded uint256 word, read as an integer. The relay
 * helper signs it as a JSON number, so a value a JavaScript number can't hold exactly is refused rather than signed
 * rounded; an empty or short answer is no nonce at all (the helper would have read it as zero).
 */
export function exactNonceWord(result: unknown): `0x${string}` {
  if (typeof result !== "string" || !UINT256_WORD_RE.test(result)) {
    throw new Error("The contract gave no nonce for this account");
  }
  if (BigInt(result) > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error("This account's nonce is too large to sign exactly");
  }
  return result as `0x${string}`;
}

/** Relays the reviewed call for `account`. Resolves with the relayed transaction's hash. */
export async function relayReviewedCall(
  route: Extract<TransactionRoute, { kind: "relayed" }>,
  account: string,
  deps: RelayDeps,
): Promise<string> {
  const chainId = route.contract.chainId;
  return sendMetaTransaction(
    {
      code: async (address) => String(await deps.rpc(chainId, "eth_getCode", [address, "latest"])),
      signTypedData: async (address, typedData) => {
        await deps.beforeSign();
        const signature = String(await deps.provider.request({ method: "eth_signTypedData_v4", params: [address, typedData] }));
        // The helper posts the call as soon as this resolves, with no wait in between.
        await deps.onSigned?.();
        return signature;
      },
    },
    account,
    // The helper's only `eth_call` is `getNonce(account)`.
    async ({ data, to }) => exactNonceWord(await deps.rpc(chainId, "eth_call", [{ to, data }, "latest"])),
    route.data,
    route.contract,
    deps.relayerUrl ?? RELAYER_URL,
    {
      postTimeoutMs: deps.postTimeoutMs ?? RELAY_POST_DEADLINE_MS,
      ...(deps.requestId ? { headers: { [AUTH_REQUEST_ID_HEADER]: deps.requestId } } : {}),
    },
  );
}

/**
 * What became of a request's relayed call, as the node shows it:
 * - `sent`, with its hash;
 * - `unknown`, when the node can't tell, or the request is gone along with whatever it recorded;
 * - `released`, when the call that held the request proved it sent nothing and let go (the request is pending again);
 * - `fulfilled`, when the app already read the request's outcome;
 * - `pending`, when the call was still being sent at the deadline.
 */
export type RelaySettled =
  | { kind: "sent"; txHash: string }
  | { kind: "unknown" }
  | { kind: "released" }
  | { kind: "fulfilled" }
  | { kind: "pending" };

/** How often a page asks the node about a call being relayed. */
export const RELAY_POLL_MS = 2_000;
/**
 * How long a page follows a call being relayed: past the node's own ceiling for a call in flight (its relayer's
 * deadline and a margin, about three minutes), after which the node reads it as unknown.
 */
export const RELAY_FOLLOW_MS = RELAY_POST_DEADLINE_MS + 60_000;

/** How long one lookup may take before it counts as failed, and is asked again (the auth API's own deadline). */
export const RELAY_LOOKUP_MS = 10_000;

/** The pace a page follows a relayed call at (RELAY_POLL_MS, RELAY_FOLLOW_MS, RELAY_LOOKUP_MS). Tests shorten it. */
export const relayFollowTiming = { intervalMs: RELAY_POLL_MS, timeoutMs: RELAY_FOLLOW_MS, lookupMs: RELAY_LOOKUP_MS };

/**
 * Waits `ms`, or less when `signal` aborts first: whether the whole wait passed.
 */
function pause(ms: number, signal?: AbortSignal): Promise<boolean> {
  return new Promise((resolve) => {
    if (signal?.aborted) return resolve(false);
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", stop);
      resolve(true);
    }, ms);
    const stop = () => {
      clearTimeout(timer);
      resolve(false);
    };
    signal?.addEventListener("abort", stop, { once: true });
  });
}

/**
 * One lookup, given at most `lookupMs` of the `leftMs` the follow has, and stopped with `signal`. Its own request is
 * aborted however it ends. A lookup that outlived `lookupMs` with time still left failed like any other, and is asked
 * again; one cut by the follow's deadline, or stopped, is null.
 */
async function lookup(
  load: (id: string, signal?: AbortSignal) => Promise<LoadResult>,
  id: string,
  { leftMs, lookupMs, signal }: { leftMs: number; lookupMs: number; signal?: AbortSignal },
): Promise<LoadResult | null> {
  const controller = new AbortController();
  let slow = false;
  const stop = () => controller.abort();
  signal?.addEventListener("abort", stop, { once: true });
  const timer = setTimeout(
    () => {
      slow = lookupMs < leftMs;
      stop();
    },
    Math.min(leftMs, lookupMs),
  );
  try {
    const stopped = new Promise<null>((resolve) =>
      controller.signal.addEventListener("abort", () => resolve(null), { once: true }),
    );
    const result = await Promise.race([load(id, controller.signal), stopped]);
    if (result === null && slow && !signal?.aborted) {
      return { kind: "error", message: "The request took too long to load." };
    }
    return result;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", stop);
    controller.abort();
  }
}

/**
 * Follows the call the node's relay holds for request `id` until it settles, asking the node every `intervalMs` for
 * at most `timeoutMs`. Each lookup and each wait is bounded by what is left of that time, and `signal` (the page left)
 * stops both: either way the call reads as `pending`, never as settled, and an answer that comes back past the
 * deadline or after the stop is not read. A lookup that fails, or takes longer than `lookupMs`, is asked again while
 * time is left. A request the node no longer has is unknown, since nothing left shows what became of its call. A
 * request the app already read still shows its call's hash, when the node has one.
 */
export async function awaitRelaySettled(
  id: string,
  load: (id: string, signal?: AbortSignal) => Promise<LoadResult>,
  {
    timeoutMs = relayFollowTiming.timeoutMs,
    intervalMs = relayFollowTiming.intervalMs,
    lookupMs = relayFollowTiming.lookupMs,
    sleep = pause,
    now = Date.now,
    signal,
  }: {
    timeoutMs?: number;
    intervalMs?: number;
    lookupMs?: number;
    /** Waits `ms` unless `signal` aborts first: whether the whole wait passed. */
    sleep?: (ms: number, signal?: AbortSignal) => Promise<boolean>;
    now?: () => number;
    /** Stops following (the page left), the lookup in flight included. */
    signal?: AbortSignal;
  } = {},
): Promise<RelaySettled> {
  const deadline = now() + timeoutMs;
  const left = () => deadline - now();
  for (;;) {
    if (signal?.aborted || left() <= 0) return { kind: "pending" };
    const status = await lookup(load, id, { leftMs: left(), lookupMs, signal });
    if (status === null || signal?.aborted || left() <= 0) return { kind: "pending" };
    const relay = status.kind === "ok" ? status.request.relay : status.kind === "fulfilled" ? status.relay : undefined;
    if (relay?.state === "sent") return { kind: "sent", txHash: relay.txHash };
    if (relay?.state === "unknown") return { kind: "unknown" };
    if (!relay && status.kind === "ok") return { kind: "released" };
    if (!relay && status.kind === "fulfilled") return { kind: "fulfilled" };
    if (status.kind === "expired" || status.kind === "not_found") return { kind: "unknown" };
    const wait = Math.min(intervalMs, left());
    if (wait <= 0 || !(await sleep(wait, signal))) return { kind: "pending" };
  }
}
