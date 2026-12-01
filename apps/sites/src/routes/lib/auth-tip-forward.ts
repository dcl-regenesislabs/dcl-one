// from: auth@e081cc6:src/shared/notifications.ts (sendTipNotification: `{type: TIP_RECEIVED, transactionHash}` to
//       `/forward-blockchain`, ADR-44 signed by the tipper). decentraland/auth is Apache-2.0.
// Tells the node about a relayed tip so the creator gets `tip_received`. The node checks the claim against its own MANA
// transfer index, keeping it until the index reaches the transaction, so one accepted forward is enough; what may succeed
// later (429, 5xx, no answer) is retried while the page is open (forwardUntil). Never throws: the tip itself is done.
import { forwardUntil, type ForwardOutcome } from "@explorer-core/features/donate/tip";

import { AuthExpiredError, signedFetch } from "@/data/lib/auth/signer";
import type { AuthIdentity } from "@/data/lib/auth/types";

export const TIP_FORWARD_PATH = "/events-notifier/forward-blockchain";
const FORWARD_TIMEOUT_MS = 10_000;
const FORWARD_WINDOW_MS = 5 * 60_000;

/** One signed forward; a failure carries the status, the Retry-After and the body code forwardUntil reads. */
async function forwardOnce(identity: AuthIdentity, transactionHash: string): Promise<void> {
  let res: Response;
  try {
    res = await signedFetch(identity, TIP_FORWARD_PATH, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ type: "tip-received", transactionHash }),
      signal: AbortSignal.timeout(FORWARD_TIMEOUT_MS),
    });
  } catch (err) {
    // A session that has expired can't sign again: refused, not retried for the whole window.
    throw { status: err instanceof AuthExpiredError ? 401 : 0 };
  }
  if (res.ok) {
    await res.body?.cancel().catch(() => {});
    return;
  }
  const body = (await res.json().catch(() => null)) as { code?: unknown } | null;
  throw { status: res.status, retryAfterSecs: Number(res.headers.get("retry-after")) || 0, code: body?.code };
}

/**
 * Forwards the tip relayed as `transactionHash`, signed by `identity`. Only the tipper's own identity is accepted by the
 * node, so the caller passes the session's identity only when it is the account that tipped.
 */
export function notifyTip(
  identity: AuthIdentity,
  transactionHash: string,
  opts: { forward?: (hash: string) => Promise<void>; sleep?: (ms: number) => Promise<void>; now?: () => number } = {},
): Promise<ForwardOutcome> {
  const now = opts.now ?? Date.now;
  return forwardUntil(transactionHash, opts.forward ?? ((hash) => forwardOnce(identity, hash)), {
    sleep: opts.sleep,
    now,
    deadline: now() + FORWARD_WINDOW_MS,
  });
}
