// How this browser answered an approval request whose call goes through Decentraland's relayer, kept by the request's id
// until the request expires. The auth server takes the first outcome posted for a request and keeps answering that the
// request is there until the app reads it, so a page of this browser open on it (a reload, another tab) can't tell from
// the server that it was answered: without this record it would offer to sign and relay the call again while the first
// call may still land, or tell the app the request was declined while another tab's call is on its way.
//
// Every answer a page gives for such a request goes through the record and a Web Lock named after the request: the
// relayed call, and a denial, a wallet's refusal or a failure alike. Before posting anything, the page claims the
// request: under the lock, it writes the claim record, the smallest one there is, which holds back every later claim.
// Only then does it post; it records the outcome once it has one, and lets go of the lock once that is recorded or the
// app has been told it (auth-relayed-owner.ts). A page that finds the lock held or a record there follows what that page
// did instead of answering too. The browser releases the lock when the page holding it goes away, so a record still
// without an outcome once another page holds the lock was left by a page that never heard back: its outcome is unknown.
// While the lock is held, that page may still record a hash (a tab the browser froze, say), so no other page settles the
// outcome for it.
import type { OutcomeError } from "./auth-request-recovery";

const PREFIX = "dcl:auth:relayed-call:v1:";
const LOCK_PREFIX = "dcl-auth-relay:";
/**
 * Where canAnswerRelayedRequests tries a claim record: outside PREFIX, so no page reads it as a request's, and exactly as
 * long, so the probe takes the room the request's own record would.
 */
const PROBE_PREFIX = "dcl:auth:relayed-prob:v1:";
/** How long a record lasts when the request's own expiry can't be read. */
const FALLBACK_LIFETIME_MS = 24 * 60 * 60 * 1000;

/** What the app is to be told: the transaction's hash, or an error (unknown outcome, refusal, failure). */
export type SubmissionOutcome = { result: string } | { error: OutcomeError };

/**
 * How the request ended, which is what a page shows for it: the call was sent (its hash), its outcome is unknown, the
 * request was declined (on the page or in the wallet), or it failed with nothing sent.
 */
export type Ending = "sent" | "unknown" | "denied" | "failed";

const ENDINGS: readonly Ending[] = ["sent", "unknown", "denied", "failed"];

/** An outcome and how it ended. */
export type Settlement = { outcome: SubmissionOutcome; ending: Ending };

export type RelayedSubmission = {
  sender: string;
  /** Null while the call is being submitted, or when its page went away before the relayer answered. */
  outcome: SubmissionOutcome | null;
  /** How it ended, once there is an outcome. */
  ending: Ending | null;
  /**
   * Whether the app has been told. A record told without an outcome is one whose outcome this browser couldn't store:
   * the page that knew it told the app.
   */
  delivered: boolean;
  /** The request's expiry, in epoch milliseconds: the record is kept until then. */
  expiresAt: number;
};

/** A record whose outcome is known. */
export type SettledSubmission = RelayedSubmission & Settlement;

/** A claim on a request's submission: the lock is held until `release`, which is safe to call more than once. */
export type SubmissionClaim = { release: () => void };

function key(requestId: string): string {
  return `${PREFIX}${requestId}`;
}

function lockName(requestId: string): string {
  return `${LOCK_PREFIX}${requestId}`;
}

function lockManager(): LockManager | null {
  const locks = typeof navigator !== "undefined" ? (navigator as { locks?: LockManager }).locks : undefined;
  return locks && typeof locks.request === "function" ? locks : null;
}

function isOutcome(value: unknown): value is SubmissionOutcome {
  if (typeof value !== "object" || value === null) return false;
  const { result, error } = value as { result?: unknown; error?: unknown };
  if (typeof result === "string") return true;
  if (typeof error !== "object" || error === null) return false;
  const { code, message } = error as { code?: unknown; message?: unknown };
  return typeof code === "number" && typeof message === "string";
}

function parse(raw: string): RelayedSubmission {
  try {
    const parsed = JSON.parse(raw) as {
      sender?: unknown;
      outcome?: unknown;
      ending?: unknown;
      delivered?: unknown;
      expiresAt?: unknown;
    };
    const outcome = isOutcome(parsed.outcome) ? parsed.outcome : null;
    // An outcome recorded without its ending is read as the relayer's: a hash was sent, anything else is unknown.
    const ending = !outcome
      ? null
      : ENDINGS.includes(parsed.ending as Ending)
        ? (parsed.ending as Ending)
        : "result" in outcome
          ? "sent"
          : "unknown";
    return {
      sender: typeof parsed.sender === "string" ? parsed.sender : "",
      outcome,
      ending,
      delivered: parsed.delivered === true,
      // A record without a readable expiry is kept: dropping it could offer the call again.
      expiresAt: typeof parsed.expiresAt === "number" ? parsed.expiresAt : Number.POSITIVE_INFINITY,
    };
  } catch {
    return { sender: "", outcome: null, ending: null, delivered: false, expiresAt: Number.POSITIVE_INFINITY };
  }
}

function write(requestId: string, record: RelayedSubmission): boolean {
  try {
    const value = JSON.stringify(record);
    localStorage.setItem(key(requestId), value);
    return localStorage.getItem(key(requestId)) === value;
  } catch {
    return false;
  }
}

function lifetime(expiresAt: number, now: number): number {
  return Number.isFinite(expiresAt) ? expiresAt : now + FALLBACK_LIFETIME_MS;
}

/** Drops the records of requests that have expired: no page can approve those again. */
function pruneExpired(now: number): void {
  try {
    for (let i = localStorage.length - 1; i >= 0; i--) {
      const name = localStorage.key(i);
      if (!name?.startsWith(PREFIX)) continue;
      const raw = localStorage.getItem(name);
      if (raw !== null && parse(raw).expiresAt <= now) localStorage.removeItem(name);
    }
  } catch {
    // Pruning is housekeeping only.
  }
}

/** The record as a settled one, when its outcome is known. */
export function asSettled(record: RelayedSubmission): SettledSubmission | null {
  return record.outcome && record.ending ? { ...record, outcome: record.outcome, ending: record.ending } : null;
}

/**
 * The record for `requestId`, or null when there is none, or it expired with its request. A record that can't be read
 * is still one: it was written before a call was posted, so it reads as a submission whose outcome is unknown. Storage
 * that can't be read at all holds none, since nothing is relayed without writing one first.
 */
export function readRelayedSubmission(requestId: string, now: number = Date.now()): RelayedSubmission | null {
  let raw: string | null;
  try {
    raw = localStorage.getItem(key(requestId));
  } catch {
    return null;
  }
  if (raw === null) return null;
  const record = parse(raw);
  if (record.expiresAt <= now) {
    forgetRelayedSubmission(requestId);
    return null;
  }
  return record;
}

/**
 * Takes the request for one page, under its lock if there is one: no record yet, so the claim record is written. It is
 * the same for a relayed call and for an answer that sends nothing, and holds only the sender and the expiry: the
 * smallest record a page writes for the request, so storage that takes no claim takes nothing else either.
 */
function takeRecord(requestId: string, sender: string, expiresAt: number, now: number): "recorded" | "taken" | "unrecorded" {
  pruneExpired(now);
  if (readRelayedSubmission(requestId, now) !== null) return "taken";
  const record: RelayedSubmission = {
    sender,
    outcome: null,
    ending: null,
    delivered: false,
    expiresAt: lifetime(expiresAt, now),
  };
  return write(requestId, record) ? "recorded" : "unrecorded";
}

/** Takes the request's lock without waiting, and its record under it; the lock is held until the claim is released. */
async function claimUnderLock(
  locks: LockManager,
  requestId: string,
  sender: string,
  expiresAt: number,
  { refuseExpired, waitMs }: { refuseExpired: boolean; waitMs?: number },
): Promise<SubmissionClaim | "taken" | "busy" | "expired" | "unrecorded"> {
  return new Promise((resolve) => {
    // Without `waitMs` the lock is taken only if it is free; with it, it is waited for that long.
    const controller = waitMs === undefined ? null : new AbortController();
    const timer = controller ? setTimeout(() => controller.abort(), waitMs) : null;
    locks
      .request(lockName(requestId), controller ? { signal: controller.signal } : { ifAvailable: true }, async (lock) => {
        if (timer !== null) clearTimeout(timer);
        if (!lock) {
          // Held by a page that recorded something (it is submitting or answering), or by one that recorded nothing:
          // one reading the record, or a claim on its way out.
          resolve(readRelayedSubmission(requestId) ? "taken" : "busy");
          return;
        }
        const now = Date.now();
        if (refuseExpired && expiresAt <= now) {
          resolve("expired");
          return;
        }
        const taken = takeRecord(requestId, sender, expiresAt, now);
        if (taken !== "recorded") {
          resolve(taken);
          return;
        }
        let release!: () => void;
        const released = new Promise<void>((done) => (release = done));
        resolve({ release });
        await released;
      })
      .catch(() => resolve(controller?.signal.aborted ? "busy" : "unrecorded"));
  });
}

/**
 * Claims the submission of `sender`'s relayed call for `requestId`, right before it is posted. `expiresAt` is the
 * request's expiry, in epoch milliseconds (NaN when it can't be read). The claim takes the request's lock without
 * waiting, then, under it, checks the request is still alive and writes the claim record:
 * - a claim, holding the lock until it is released;
 * - `taken` when another page holds the lock (it is answering) or the request was already answered here: nothing is
 *   posted;
 * - `expired` when the request has expired (a wallet that answered after it did): nothing is recorded or posted;
 * - `unavailable` when this browser has no Web Locks or can't store the claim record: nothing is posted.
 * A lock held by a page that recorded nothing (one reading the record, or a claim on its way out) is waited for, up to
 * `waitMs`, rather than dropping a signature the reader just gave; past that it is `taken`.
 */
export async function claimRelayedSubmission(
  requestId: string,
  sender: string,
  expiresAt: number,
  waitMs: number = CLAIM_LOCK_WAIT_MS,
): Promise<SubmissionClaim | "taken" | "expired" | "unavailable"> {
  const locks = lockManager();
  if (!locks) return "unavailable";
  let claim = await claimUnderLock(locks, requestId, sender, expiresAt, { refuseExpired: true });
  if (claim === "busy") claim = await claimUnderLock(locks, requestId, sender, expiresAt, { refuseExpired: true, waitMs });
  if (claim === "unrecorded") return "unavailable";
  return claim === "busy" ? "taken" : claim;
}

/** How long a claim waits for the request's lock when the page holding it recorded nothing. */
export const CLAIM_LOCK_WAIT_MS = 5_000;

/**
 * Claims `requestId` for an answer of `sender`'s that sends nothing through the relayer (a denial, a wallet's refusal, a
 * failure), before anything is posted. It writes the same claim record as a relayed call, under the lock, so every later
 * claim finds the request taken whether or not the answer itself then fits in storage:
 * - a claim, holding the lock until it is released;
 * - `taken` when another page holds the lock (it is submitting or answering) or the request was already answered here:
 *   that page's answer is the one to follow;
 * - `unrecorded` when this browser has no Web Locks or the claim record can't be stored: nothing may be posted. Without
 *   Web Locks nothing makes the claim atomic across tabs, or tells a page still answering from one that went away, so
 *   no answer is given there, as no call is relayed (claimRelayedSubmission refuses too).
 * A lock held by a page that recorded nothing (one reading the record, or a claim on its way out) is waited for, up to
 * `waitMs`, rather than dropping the answer.
 */
export async function claimRelayedAnswer(
  requestId: string,
  sender: string,
  expiresAt: number,
  waitMs: number = CLAIM_LOCK_WAIT_MS,
): Promise<SubmissionClaim | "taken" | "unrecorded"> {
  const locks = lockManager();
  if (!locks) return "unrecorded";
  const claim = await claimUnderLock(locks, requestId, sender, expiresAt, { refuseExpired: false });
  if (claim !== "busy") return claim === "expired" ? "unrecorded" : claim;
  const waited = await claimUnderLock(locks, requestId, sender, expiresAt, { refuseExpired: false, waitMs });
  if (waited === "busy") return "taken";
  return waited === "expired" ? "unrecorded" : waited;
}

/**
 * Whether this browser can answer `requestId`, a relayed request, at all, checked before any wallet is asked: it has Web
 * Locks, which keep the answer to one tab, and its storage takes the request's claim record for `sender` and the
 * request's expiry. The records of expired requests are dropped first, as the claim itself does, and the probe is a key
 * and value of the claim record's size, written beside it and removed at once. Neither guarantees the claim later
 * succeeds (that is checked under the lock); both rule out asking for a signature that couldn't be sent.
 */
export function canAnswerRelayedRequests(requestId: string, sender: string, expiresAt: number): boolean {
  if (!lockManager()) return false;
  const now = Date.now();
  pruneExpired(now);
  const probe: RelayedSubmission = { sender, outcome: null, ending: null, delivered: false, expiresAt: lifetime(expiresAt, now) };
  const probeKey = `${PROBE_PREFIX}${requestId}`;
  try {
    const value = JSON.stringify(probe);
    localStorage.setItem(probeKey, value);
    const stored = localStorage.getItem(probeKey) === value;
    localStorage.removeItem(probeKey);
    return stored;
  } catch {
    return false;
  }
}

/**
 * Waits up to `waitMs` for a page answering `requestId` to record its answer and let go of the lock, then reads the
 * record while holding the lock itself:
 * - the record, once it holds an outcome;
 * - `delivered` when the page that held it told the app an outcome this browser couldn't store;
 * - the record, settled with `orphaned` (unknown), when it holds none: the page that submitted it went away before the
 *   relayer answered, so the call may or may not have landed;
 * - null when there is no record: the other page sent nothing and let go;
 * - `pending` when the wait ended with the lock still held: the other page is still submitting, or the browser froze it,
 *   or it is still telling the app an outcome it couldn't store. Nothing is settled for it.
 * - `unrecoverable` when this browser has no Web Locks and the record holds no outcome: whether the page that wrote it
 *   is still answering can't be known, so nothing is settled or told for it.
 */
export async function awaitRelayedSubmission(
  requestId: string,
  waitMs: number,
  orphaned: SubmissionOutcome,
): Promise<SettledSubmission | null | "delivered" | "pending" | "unrecoverable"> {
  const locks = lockManager();
  if (!locks) {
    const record = readRelayedSubmission(requestId);
    if (!record) return null;
    return asSettled(record) ?? (record.delivered ? "delivered" : "unrecoverable");
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), waitMs);
  try {
    return await locks.request(lockName(requestId), { signal: controller.signal }, async () => {
      const record = readRelayedSubmission(requestId);
      if (!record) return null;
      const known = asSettled(record);
      if (known) return known;
      if (record.delivered) return "delivered";
      const unknown: SettledSubmission = { ...record, outcome: orphaned, ending: "unknown", delivered: false };
      write(requestId, unknown);
      return unknown;
    });
  } catch {
    // The wait ended before the lock was free (or the lock couldn't be asked for): the page answering still holds it.
    return "pending";
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Records what became of the call the page claimed, which still holds the lock. False when storage refuses it: the
 * outcome is then only in that page, which keeps the lock until the app has been told.
 */
export function settleRelayedSubmission(requestId: string, settlement: Settlement): boolean {
  const record = readRelayedSubmission(requestId);
  return record !== null && write(requestId, { ...record, ...settlement, delivered: false });
}

/**
 * Records that the app has been told: the record stays, as the request's marker, until the request expires. An outcome
 * the record couldn't hold is stored with it if it fits now; otherwise the record only says the app was told.
 */
export function markRelayedSubmissionDelivered(requestId: string, told?: Settlement): void {
  const record = readRelayedSubmission(requestId);
  if (!record) return;
  if (!record.outcome && told && write(requestId, { ...record, ...told, delivered: true })) return;
  write(requestId, { ...record, delivered: true });
}

/** Forgets the submission: nothing of it went out and nothing was answered, so a new approval may submit the call. */
export function forgetRelayedSubmission(requestId: string): void {
  try {
    localStorage.removeItem(key(requestId));
  } catch {
    // Nothing to do: storage that can't be written can't be cleared either.
  }
}
