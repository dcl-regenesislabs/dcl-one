import type { Hex } from "viem";
import type { CartStorage } from "../cart/storage";
import { pendingGrantKey, type GrantTarget } from "./persistenceKeys";

/**
 * How long a retry after a lost answer waits before sending the same signed approve again. It only ever allows that
 * check-and-resend: no time lets a recorded grant go.
 */
export const PENDING_GRANT_HOLD_MS = 60_000;

/**
 * An exact grant sent and not seen to land, kept for every tab of this browser and across a restart: the execution it
 * signed (sent again as is it can still run at most once, since it names one nonce), the allowance it sets (`amount`, in
 * wei) and the attempt that made it, the only one that changes or clears it.
 */
export type PendingGrant = { at: number; attempt: string; amount: string; to: string; data: Hex; nonce: string };

export function createPendingGrantStore<A extends GrantTarget>(
  storageForPage: () => CartStorage | null,
  verify: (grant: PendingGrant, auth: A, account: string) => boolean,
) {
  const digits = (v: unknown): v is string => typeof v === "string" && /^\d+$/.test(v);

  /**
   * The exact grant to `auth` this account sent, from any tab, as recorded; whether it can still run is `pendingGrantOpen`'s.
   * A record whose call is not this account's approve of its `amount` to `auth`'s spender, at `auth`'s token, is none: it is
   * no signed call of this code, and nothing would be sent again from it.
   */
  function readPendingGrant(auth: A, account: string): PendingGrant | null {
    try {
      const raw = storageForPage()?.getItem(pendingGrantKey(auth, account)) ?? null;
      const g = raw ? (JSON.parse(raw) as Record<string, unknown> | null) : null;
      if (!g || typeof g.at !== "number" || typeof g.attempt !== "string" || !digits(g.amount)) return null;
      if (typeof g.to !== "string" || typeof g.data !== "string" || !digits(g.nonce)) return null;
      const grant: PendingGrant = { at: g.at, attempt: g.attempt, amount: g.amount, to: g.to, data: g.data as Hex, nonce: g.nonce };
      return verify(grant, auth, account) ? grant : null;
    } catch {
      return null;
    }
  }

  /** Whether the record was kept (written and read back): a grant is sent only once it is. */
  function writePendingGrant(auth: A, account: string, grant: PendingGrant): boolean {
    try {
      const storage = storageForPage();
      if (!storage) return false;
      const key = pendingGrantKey(auth, account);
      const value = JSON.stringify(grant);
      storage.setItem(key, value);
      return storage.getItem(key) === value;
    } catch {
      return false;
    }
  }

  /**
   * Puts `next` in `current`'s place, in one write, only while the record is `current`'s attempt. Should the write fail,
   * `current` stays: callers rely on that (a replacement left at the very nonce it shares with `next` still holds the sale).
   */
  function replacePendingGrant(auth: A, account: string, current: PendingGrant, next: PendingGrant): boolean {
    if (readPendingGrant(auth, account)?.attempt !== current.attempt) return false;
    return writePendingGrant(auth, account, next);
  }

  /** Clears the record only while it is `grant`'s attempt: another attempt's stays. */
  function clearPendingGrant(auth: A, account: string, grant: PendingGrant | null): void {
    if (!grant) return;
    try {
      if (readPendingGrant(auth, account)?.attempt === grant.attempt) storageForPage()?.removeItem(pendingGrantKey(auth, account));
    } catch {
      // Nothing was stored.
    }
  }
  return { readPendingGrant, writePendingGrant, replacePendingGrant, clearPendingGrant };
}
