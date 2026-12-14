import { fetchReferrerProfile, referrerFromAddress, resolveReferrerAddress, type ReferrerVM } from "./referral";

const RESOLVE_RETRY_DELAY_MS = 150;

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) return Promise.reject(signal.reason);
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason);
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

/** The invite's referrer: the wallet its NAME or address names, with the profile's name and face when the node has them. */
export async function loadInviteReferral(referrerParam: string, signal?: AbortSignal): Promise<{ referrer: ReferrerVM }> {
  const trimmed = referrerParam.trim();
  let address: string | null;
  try {
    address = await resolveReferrerAddress(trimmed, { signal });
  } catch (err) {
    if (signal?.aborted) throw err;
    await sleep(RESOLVE_RETRY_DELAY_MS, signal);
    address = await resolveReferrerAddress(trimmed, { signal });
  }
  const referrer = address
    ? await fetchReferrerProfile(address, { signal }).catch(() => referrerFromAddress(address))
    : referrerFromAddress(null);
  return { referrer };
}
