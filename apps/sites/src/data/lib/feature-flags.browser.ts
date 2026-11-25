// decentraland.org's rollout flags for a page the server did not render: a client navigation into the Shop (its
// loader runs in the browser) or the native shop. The feature-flags service would tell this document's own Referer that
// every flag is off, so they come from this server's reading (/internal/feature-flags). Read once per document: a page
// the server rendered, or an earlier navigation, has already primed them. Every Sites and native Shop tree provides
// `readDappsFlags` as its reader, never the service: it refuses this site's origin.

import { primeRemoteFlags, remoteFlagsPrimed, type RemoteFlagsAnswer } from "@dcl/one-ui/apps/shop/remote-flags";

const TIMEOUT_MS = 1_500;

type InflightRead = {
  controller: AbortController;
  promise: Promise<RemoteFlagsAnswer>;
  waiters: number;
};

let inflight: InflightRead | null = null;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isBooleanMap(value: unknown): value is Record<string, boolean> {
  return isRecord(value) && Object.values(value).every((v) => typeof v === "boolean");
}

function isStringMap(value: unknown): value is Record<string, string> {
  return isRecord(value) && Object.values(value).every((v) => typeof v === "string");
}

async function fetchDappsFlags(signal: AbortSignal): Promise<RemoteFlagsAnswer> {
  const res = await fetch("/internal/feature-flags?variants=1", { signal });
  if (!res.ok) {
    await res.body?.cancel().catch(() => {});
    throw new Error(`feature flags: HTTP ${res.status}`);
  }
  const body: unknown = await res.json();
  if (!isRecord(body)) {
    throw new Error("feature flags: malformed response");
  }
  // `{ flags, variants }`; a bare flags map is what a server from before the variants answers.
  if ("flags" in body) {
    if (!isBooleanMap(body.flags)) {
      throw new Error("feature flags: malformed flags");
    }
    if (body.variants !== undefined && !isStringMap(body.variants)) {
      throw new Error("feature flags: malformed variants");
    }
    return { flags: body.flags, variants: body.variants ?? {} };
  }
  if (!isBooleanMap(body)) {
    throw new Error("feature flags: malformed flags");
  }
  return { flags: body, variants: {} };
}

/** This server's reading of the flags; throws when it has no answer. Overlapping callers share one request. */
export function readDappsFlags(signal: AbortSignal): Promise<RemoteFlagsAnswer> {
  if (signal.aborted) return Promise.reject(signal.reason);
  let current = inflight;
  if (!current) {
    const controller = new AbortController();
    const entry: InflightRead = {
      controller,
      waiters: 0,
      promise: fetchDappsFlags(controller.signal).finally(() => {
        if (inflight === entry) inflight = null;
      }),
    };
    inflight = entry;
    current = entry;
  }
  const entry = current;
  entry.waiters++;
  return new Promise<RemoteFlagsAnswer>((resolve, reject) => {
    let settled = false;
    const finish = (fn: () => void) => {
      if (settled) return;
      settled = true;
      signal.removeEventListener("abort", onAbort);
      fn();
    };
    const onAbort = () => {
      finish(() => {
        entry.waiters--;
        if (entry.waiters === 0) {
          if (inflight === entry) inflight = null;
          entry.controller.abort(signal.reason);
        }
        reject(signal.reason);
      });
    };
    signal.addEventListener("abort", onAbort, { once: true });
    entry.promise.then(
      (answer) => finish(() => resolve(answer)),
      (err) => finish(() => reject(err)),
    );
  });
}

/** Primes the flags unless already primed; on no answer (or a slow one) they stay off, as before any answer. */
export async function primeDappsFlags(): Promise<void> {
  if (remoteFlagsPrimed()) return;
  try {
    const { flags, variants } = await readDappsFlags(AbortSignal.timeout(TIMEOUT_MS));
    // Shop may have hydrated with its loader answer while this request was pending.
    if (!remoteFlagsPrimed()) primeRemoteFlags(flags, variants);
  } catch {
    // Off, as before any answer.
  }
}
