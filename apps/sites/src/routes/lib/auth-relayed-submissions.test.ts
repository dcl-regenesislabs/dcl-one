// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  awaitRelayedSubmission,
  canAnswerRelayedRequests,
  claimRelayedAnswer,
  claimRelayedSubmission,
  forgetRelayedSubmission,
  markRelayedSubmissionDelivered,
  readRelayedSubmission,
  settleRelayedSubmission,
  type SubmissionClaim,
} from "./auth-relayed-submissions";
import { installFakeLocks, type FakeLocks } from "./auth-web-locks-fixture";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
const SENDER = "0x1234567890abcdef1234567890abcdef12345678";
const HASH = `0x${"cd".repeat(32)}`;
const UNKNOWN = { error: { code: 999, message: "may still go through" } };
const SENT = { outcome: { result: HASH }, ending: "sent" } as const;
const DECLINED = { outcome: { error: { code: -32003, message: "Request rejected" } }, ending: "denied" } as const;
const LOCK = `dcl-auth-relay:${REQUEST}`;

let locks: FakeLocks;
const later = () => Date.now() + 60_000;

beforeEach(() => {
  localStorage.clear();
  locks = installFakeLocks();
});

afterEach(() => {
  locks.uninstall();
  vi.restoreAllMocks();
});

function claimed(claim: SubmissionClaim | string): SubmissionClaim {
  if (typeof claim === "string") throw new Error(`expected a claim, got ${claim}`);
  return claim;
}

describe("a relayed submission's claim", () => {
  it("goes to one page only when two claim at once, and holds the lock until released", async () => {
    const [first, second] = await Promise.all([
      claimRelayedSubmission(REQUEST, SENDER, later()),
      claimRelayedSubmission(REQUEST, SENDER, later()),
    ]);
    expect([first, second].filter((claim) => typeof claim !== "string")).toHaveLength(1);
    expect([first, second]).toContain("taken");
    expect(locks.isHeld(LOCK)).toBe(true);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ sender: SENDER, outcome: null, delivered: false });
    (typeof first === "string" ? claimed(second) : claimed(first)).release();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
  });

  it("is taken while a submission is recorded, delivered or not, until the request expires", async () => {
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    settleRelayedSubmission(REQUEST, SENT);
    claim.release();
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");
    markRelayedSubmissionDelivered(REQUEST);
    // The delivered record stays as the request's marker: a page that loaded the request earlier can't submit it again.
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: { result: HASH }, delivered: true });
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");

    // Once the request has expired, so has its marker.
    vi.spyOn(Date, "now").mockReturnValue(later() + 1);
    expect(readRelayedSubmission(REQUEST)).toBeNull();
  });

  it("can be claimed again once nothing of the call went out", async () => {
    claimed(await claimRelayedSubmission(REQUEST, SENDER, later())).release();
    forgetRelayedSubmission(REQUEST);
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(typeof (await claimRelayedSubmission(REQUEST, SENDER, later()))).toBe("object");
  });

  it("isn't made once the request has expired, so a signature the wallet gave late isn't posted", async () => {
    expect(await claimRelayedSubmission(REQUEST, SENDER, Date.now() - 1)).toBe("expired");
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(await claimRelayedSubmission(REQUEST, SENDER, Date.now())).toBe("expired");
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(localStorage.getItem(`dcl:auth:relayed-call:v1:${REQUEST}`)).toBeNull();
    // A request whose expiry can't be read is kept for a day, as before.
    claimed(await claimRelayedSubmission(REQUEST, SENDER, Number.NaN)).release();
    expect(readRelayedSubmission(REQUEST)?.expiresAt).toBeGreaterThan(Date.now() + 60 * 60 * 1000);
  });

  it("isn't made where the record can't be stored, or the browser has no Web Locks: the call isn't posted", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    });
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("unavailable");
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    setItem.mockRestore();

    locks.uninstall();
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("unavailable");
    expect(readRelayedSubmission(REQUEST)).toBeNull();
  });
});

/** Storage that takes no record of the request's longer than `limit` characters, as a quota at a fixed level would. */
function storageUpTo(limit: number) {
  const setItem = Storage.prototype.setItem;
  return vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
    if (name.endsWith(REQUEST) && value.length > limit) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    setItem.call(this, name, value);
  });
}

/** The length of the claim record for SENDER, the smallest record a page writes for the request. */
function claimRecordLength(): number {
  return JSON.stringify({ sender: SENDER, outcome: null, ending: null, delivered: false, expiresAt: later() }).length;
}

describe("a claim for an answer that sends nothing", () => {
  it("writes the claim record under the lock, which holds back any later claim until the request expires", async () => {
    const claim = claimed(await claimRelayedAnswer(REQUEST, SENDER, later()));
    expect(locks.isHeld(LOCK)).toBe(true);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ sender: SENDER, outcome: null, ending: null, delivered: false });
    // A wallet prompt left open elsewhere signs meanwhile: its call isn't claimed.
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");
    settleRelayedSubmission(REQUEST, DECLINED);
    claim.release();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("taken");
  });

  it("loses to a page submitting the call, and to an answer already recorded", async () => {
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("taken");
    settleRelayedSubmission(REQUEST, SENT);
    claim.release();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("taken");
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: { result: HASH }, ending: "sent" });
  });

  it("holds back a later claim in storage that takes the claim record but not the answer", async () => {
    const limit = claimRecordLength();
    const quota = storageUpTo(limit);
    const claim = claimed(await claimRelayedAnswer(REQUEST, SENDER, later()));
    // The denial doesn't fit: the claim record stays, and still holds back the call's claim.
    expect(settleRelayedSubmission(REQUEST, DECLINED)).toBe(false);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");
    // Once the app is told, the record says so in no more room than the claim took.
    markRelayedSubmissionDelivered(REQUEST, DECLINED);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: true });
    claim.release();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("taken");
    quota.mockRestore();
  });

  it("is unrecorded where storage takes no claim record, or where there are no Web Locks, and writes nothing", async () => {
    const quota = storageUpTo(0);
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("unrecorded");
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(readRelayedSubmission(REQUEST)).toBeNull();
    quota.mockRestore();
    // Without Web Locks nothing makes a claim atomic across tabs: no answer is claimed, as no call is.
    locks.uninstall();
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("unrecorded");
    expect(await claimRelayedAnswer(REQUEST, SENDER, later())).toBe("unrecorded");
    expect(readRelayedSubmission(REQUEST)).toBeNull();
    expect(await claimRelayedSubmission(REQUEST, SENDER, later())).toBe("unavailable");
  });

  it("waits briefly for a lock held by a page that recorded nothing, rather than dropping the answer", async () => {
    // A page reading the record, or a claim on its way out, holds the lock for a moment.
    const letGo = locks.hold(LOCK);
    await Promise.resolve();
    const answering = claimRelayedAnswer(REQUEST, SENDER, later(), 5_000);
    await new Promise((done) => setTimeout(done, 30));
    letGo();
    claimed(await answering).release();
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ sender: SENDER, outcome: null });

    // Held past the wait: the answer follows whoever holds it.
    localStorage.clear();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    const stillHeld = locks.hold(LOCK);
    await Promise.resolve();
    expect(await claimRelayedAnswer(REQUEST, SENDER, later(), 30)).toBe("taken");
    expect(readRelayedSubmission(REQUEST)).toBeNull();
    stillHeld();
  });
});

describe("an outcome storage refuses", () => {
  it("is reported, and the record says the app was told once it is, with the outcome if it fits by then", async () => {
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    const setItem = Storage.prototype.setItem;
    const refuse = vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name, value) {
      if (value.includes(HASH)) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
      setItem.call(this, name, value);
    });
    expect(settleRelayedSubmission(REQUEST, SENT)).toBe(false);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });
    // Told, while it still doesn't fit: the record only says so, and a waiting page settles nothing.
    markRelayedSubmissionDelivered(REQUEST, SENT);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: true });
    claim.release();
    expect(await awaitRelayedSubmission(REQUEST, 5_000, UNKNOWN)).toBe("delivered");
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: true });

    // Once it fits, the outcome is kept with the record.
    refuse.mockRestore();
    markRelayedSubmissionDelivered(REQUEST, SENT);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: { result: HASH }, ending: "sent", delivered: true });
  });
});

describe("a relayed call's claim while another page holds the lock without recording anything", () => {
  it("waits for that page, then claims", async () => {
    const letGo = locks.hold(LOCK);
    await Promise.resolve();
    const claiming = claimRelayedSubmission(REQUEST, SENDER, later(), 5_000);
    await new Promise((done) => setTimeout(done, 30));
    letGo();
    claimed(await claiming).release();
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ sender: SENDER, outcome: null });
  });

  it("is taken past the wait, and still checks the expiry once it holds the lock", async () => {
    const stillHeld = locks.hold(LOCK);
    await Promise.resolve();
    expect(await claimRelayedSubmission(REQUEST, SENDER, later(), 30)).toBe("taken");
    expect(readRelayedSubmission(REQUEST)).toBeNull();
    const expiring = claimRelayedSubmission(REQUEST, SENDER, Date.now() + 10, 5_000);
    await new Promise((done) => setTimeout(done, 40));
    stillHeld();
    expect(await expiring).toBe("expired");
  });
});

describe("the fake lock manager", () => {
  it("grants a lock at once only when no request is queued for it, as the Web Locks API does", async () => {
    const letGo = locks.hold(LOCK);
    await Promise.resolve();
    const queued = navigator.locks.request(LOCK, async () => "queued");
    letGo();
    // Released, but the queued request comes first.
    expect(await navigator.locks.request(LOCK, { ifAvailable: true }, async (lock) => (lock ? "granted" : "refused"))).toBe(
      "refused",
    );
    expect(await queued).toBe("queued");
  });
});

/**
 * Storage that holds at most `quota` characters of keys and values in all, as a browser's quota does: a write that would
 * pass it throws, whatever it replaces is counted out first.
 */
function storageQuota(quota: number) {
  const setItem = Storage.prototype.setItem;
  const used = (store: Storage) => {
    let total = 0;
    for (let i = 0; i < store.length; i++) {
      const name = store.key(i) ?? "";
      total += name.length + (store.getItem(name) ?? "").length;
    }
    return total;
  };
  return vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
    const replaced = this.getItem(name);
    const after = used(this) - (replaced === null ? 0 : name.length + replaced.length) + name.length + value.length;
    if (after > quota) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    setItem.call(this, name, value);
  });
}

/** The room the request's claim record takes: its key and its value. */
function claimRoom(expiresAt: number): number {
  const value = JSON.stringify({ sender: SENDER, outcome: null, ending: null, delivered: false, expiresAt });
  return `dcl:auth:relayed-call:v1:${REQUEST}`.length + value.length;
}

describe("whether this browser can answer a relayed request", () => {
  it("can where it has Web Locks and storage takes a claim record, and leaves nothing behind", () => {
    expect(canAnswerRelayedRequests(REQUEST, SENDER, later())).toBe(true);
    expect(localStorage.length).toBe(0);
  });

  it("can't where storage takes no claim record, or there are no Web Locks", () => {
    const quota = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    });
    expect(canAnswerRelayedRequests(REQUEST, SENDER, later())).toBe(false);
    quota.mockRestore();
    locks.uninstall();
    expect(canAnswerRelayedRequests(REQUEST, SENDER, later())).toBe(false);
  });

  it("agrees with the claim at the quota: room for the request's record exactly, or one character less", async () => {
    const expiresAt = later();
    const exact = storageQuota(claimRoom(expiresAt));
    expect(canAnswerRelayedRequests(REQUEST, SENDER, expiresAt)).toBe(true);
    claimed(await claimRelayedSubmission(REQUEST, SENDER, expiresAt)).release();
    exact.mockRestore();
    localStorage.clear();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));

    const short = storageQuota(claimRoom(expiresAt) - 1);
    expect(canAnswerRelayedRequests(REQUEST, SENDER, expiresAt)).toBe(false);
    expect(await claimRelayedSubmission(REQUEST, SENDER, expiresAt)).toBe("unavailable");
    short.mockRestore();
  });

  it("drops expired requests' records first, as the claim does, so their room counts", async () => {
    const expiresAt = later();
    const stale = JSON.stringify({ sender: SENDER, outcome: UNKNOWN, ending: "unknown", delivered: true, expiresAt: Date.now() - 1 });
    localStorage.setItem("dcl:auth:relayed-call:v1:old-request", stale);
    // Full with the expired record: there is room for the claim only once it is dropped.
    const quota = storageQuota(claimRoom(expiresAt) + 10);
    expect(canAnswerRelayedRequests(REQUEST, SENDER, expiresAt)).toBe(true);
    expect(localStorage.getItem("dcl:auth:relayed-call:v1:old-request")).toBeNull();
    claimed(await claimRelayedSubmission(REQUEST, SENDER, expiresAt)).release();
    quota.mockRestore();
  });
});

describe("waiting for another page's submission", () => {
  it("reads the outcome the submitting page records before it lets go", async () => {
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    const waiting = awaitRelayedSubmission(REQUEST, 5_000, UNKNOWN);
    settleRelayedSubmission(REQUEST, SENT);
    claim.release();
    expect(await waiting).toMatchObject({ outcome: { result: HASH } });
  });

  it("settles the outcome as unknown, holding the lock, once the submitting page went away without an answer", async () => {
    // A page that never heard back: its record, and no lock.
    claimed(await claimRelayedSubmission(REQUEST, SENDER, later())).release();
    expect(await awaitRelayedSubmission(REQUEST, 5_000, UNKNOWN)).toMatchObject({ outcome: UNKNOWN, delivered: false });
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: UNKNOWN, delivered: false });
  });

  it("settles nothing while the submitting page still holds the lock past the wait, and reads its hash once it lets go", async () => {
    // A submitting page the browser froze: its record, and the lock it still holds.
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    expect(await awaitRelayedSubmission(REQUEST, 20, UNKNOWN)).toBe("pending");
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });
    expect(locks.isHeld(LOCK)).toBe(true);

    // It wakes up with the relayer's answer.
    settleRelayedSubmission(REQUEST, SENT);
    claim.release();
    expect(await awaitRelayedSubmission(REQUEST, 5_000, UNKNOWN)).toMatchObject({ outcome: { result: HASH } });
  });

  it("finds nothing when the other page sent nothing and let go", async () => {
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    const waiting = awaitRelayedSubmission(REQUEST, 5_000, UNKNOWN);
    forgetRelayedSubmission(REQUEST);
    claim.release();
    expect(await waiting).toBeNull();
  });

  it("can't recover a record without an outcome where there are no Web Locks, and settles nothing", async () => {
    claimed(await claimRelayedSubmission(REQUEST, SENDER, later())).release();
    locks.uninstall();
    expect(await awaitRelayedSubmission(REQUEST, 20, UNKNOWN)).toBe("unrecoverable");
    expect(await awaitRelayedSubmission(REQUEST, 20, UNKNOWN)).toBe("unrecoverable");
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });
  });
});

describe("a relayed submission's record", () => {
  it("reads as a submission whose outcome is unknown when what it holds can't be read, and is kept", () => {
    localStorage.setItem(`dcl:auth:relayed-call:v1:${REQUEST}`, "{not json");
    expect(readRelayedSubmission(REQUEST)).toEqual({
      sender: "",
      outcome: null,
      ending: null,
      delivered: false,
      expiresAt: Number.POSITIVE_INFINITY,
    });
    localStorage.setItem(`dcl:auth:relayed-call:v1:${REQUEST}`, JSON.stringify({ sender: SENDER, outcome: { error: "lost" } }));
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ sender: SENDER, outcome: null, delivered: false });
  });

  it("keeps an unknown outcome, and drops other requests' expired records when a claim is made", async () => {
    localStorage.setItem(
      "dcl:auth:relayed-call:v1:old-request",
      JSON.stringify({ sender: SENDER, outcome: UNKNOWN, delivered: true, expiresAt: Date.now() - 1 }),
    );
    const claim = claimed(await claimRelayedSubmission(REQUEST, SENDER, later()));
    settleRelayedSubmission(REQUEST, { outcome: UNKNOWN, ending: "unknown" });
    claim.release();
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: UNKNOWN, delivered: false });
    expect(localStorage.getItem("dcl:auth:relayed-call:v1:old-request")).toBeNull();
  });
});
