// from: auth@e081cc6:src/shared/utils/clockSync.ts (the tolerance and the fail-open check),
//       src/shared/auth/httpClient.ts (checkHealth: GET /health/live, `{ timestamp }` in milliseconds)
// decentraland/auth is Apache-2.0.
// Whether this device's clock agrees with the sign-in relay's. A signed fetch (ADR-44) carries the device's time, and
// the relay refuses one dated more than 60 s in its past or in its future (library/dcl-auth's signed fetch,
// MAX_FUTURE_SKEW_SECS), so a clock off either way fails every signed request after sign-in with nothing to say why.
// The sign-in page checks once a session is made and warns, as upstream's does. Upstream allows five minutes ahead,
// because its relay doesn't refuse a future date; this one does, so the margin is the same on both sides.

/** How far the device may lag the server: half the relay's 60 s limit, leaving the rest to the request's latency. */
export const MAX_CLOCK_BEHIND_MS = 30 * 1000;
/** How far it may run ahead: half the relay's 60 s limit on future dates, for the same reason. */
export const MAX_CLOCK_AHEAD_MS = 30 * 1000;

export function isClockSynchronized(serverTimestamp: number, now: number = Date.now()): boolean {
  const drift = now - serverTimestamp; // negative when the device is behind
  return drift >= -MAX_CLOCK_BEHIND_MS && drift <= MAX_CLOCK_AHEAD_MS;
}

/** How long the check may take, the answer's body included, before the sign-in goes on without it. */
export const CLOCK_CHECK_TIMEOUT_MS = 5_000;

/**
 * Asks the relay for its time (`GET <authApiUrl>/health/live`): true when the clocks agree, false when they don't, and
 * null when the check itself couldn't be made (a network error, a bad answer, no answer within five seconds). It is
 * best-effort: a caller goes on for null, so it never keeps a reader from signing in. The deadline is the page's own timer, so it holds on browsers without
 * `AbortSignal.timeout` (Safari before 16) and through a body that stops arriving; it also aborts the request.
 */
export async function checkClockSync(authApiUrl: string, fetchImpl: typeof fetch = fetch): Promise<boolean | null> {
  const controller = typeof AbortController === "function" ? new AbortController() : null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const deadline = new Promise<null>((resolve) => {
    timer = setTimeout(() => {
      controller?.abort();
      resolve(null);
    }, CLOCK_CHECK_TIMEOUT_MS);
  });
  const check = (async () => {
    const res = await fetchImpl(`${authApiUrl.replace(/\/+$/, "")}/health/live`, {
      cache: "no-store",
      signal: controller?.signal,
    });
    if (!res.ok) {
      void res.body?.cancel().catch(() => {});
      return null;
    }
    const body = (await res.json().catch(() => null)) as { timestamp?: unknown } | null;
    return typeof body?.timestamp === "number" && Number.isFinite(body.timestamp) ? isClockSynchronized(body.timestamp) : null;
  })().catch(() => null);
  try {
    return await Promise.race([check, deadline]);
  } finally {
    clearTimeout(timer);
  }
}
