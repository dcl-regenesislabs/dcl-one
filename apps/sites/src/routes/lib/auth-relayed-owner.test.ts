// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { forgetSubmissionOwners, ownSubmission, submissionOwner, type OwnerView, type SubmissionOwner } from "./auth-relayed-owner";
import { claimRelayedSubmission, readRelayedSubmission, type SubmissionClaim } from "./auth-relayed-submissions";
import { installFakeLocks, type FakeLocks } from "./auth-web-locks-fixture";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
const SENDER = "0x1234567890abcdef1234567890abcdef12345678";
const HASH = `0x${"cd".repeat(32)}`;
const SENT = { outcome: { result: HASH }, ending: "sent" } as const;
const LOCK = `dcl-auth-relay:${REQUEST}`;
const RETRIES = [10, 10] as const;

let locks: FakeLocks;

beforeEach(() => {
  localStorage.clear();
  locks = installFakeLocks();
  forgetSubmissionOwners();
});

afterEach(() => {
  locks.uninstall();
  vi.restoreAllMocks();
});

async function claim(): Promise<SubmissionClaim> {
  const claimed = await claimRelayedSubmission(REQUEST, SENDER, Date.now() + 60_000);
  if (typeof claimed === "string") throw new Error(`expected a claim, got ${claimed}`);
  return claimed;
}

/** Storage that refuses any record holding the hash: the claim fits, the settled record doesn't. */
function refuseTheHash() {
  const setItem = Storage.prototype.setItem;
  return vi.spyOn(Storage.prototype, "setItem").mockImplementation(function (this: Storage, name: string, value: string) {
    if (value.includes(HASH)) throw new DOMException("The quota has been exceeded.", "QuotaExceededError");
    setItem.call(this, name, value);
  });
}

/** The auth API's answers to the outcome, in order; it keeps refusing once they run out. */
function authApi(...answers: boolean[]) {
  return vi.fn(async () => answers.shift() ?? false);
}

describe("a relayed request's owner", () => {
  it("lets go of the lock once the outcome is recorded, before the app is told", async () => {
    let tell!: (told: boolean) => void;
    const deliver = vi.fn(() => new Promise<boolean>((resolve) => (tell = resolve)));
    const owner = ownSubmission(REQUEST, await claim(), SENDER, deliver, RETRIES);
    expect(submissionOwner(REQUEST)).toBe(owner);
    owner.settle(SENT);
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(owner.view()).toMatchObject({ settlement: SENT, delivery: "delivering" });
    tell(true);
    await vi.waitFor(() => expect(owner.view().delivery).toBe("delivered"));
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: { result: HASH }, delivered: true });
    expect(deliver).toHaveBeenCalledWith(SENDER, { result: HASH });
    expect(submissionOwner(REQUEST)).toBeNull();
  });

  it("keeps an outcome storage refuses, and the lock, while a page shows it, until the app is told", async () => {
    refuseTheHash();
    const deliver = authApi(false, true);
    const owner = ownSubmission(REQUEST, await claim(), SENDER, deliver, RETRIES);
    const views: OwnerView[] = [];
    owner.subscribe((view) => views.push(view));
    owner.settle(SENT);
    await vi.waitFor(() => expect(owner.view().delivery).toBe("failed"));
    // Shown: nothing is retried on its own, and the lock stays.
    await new Promise((done) => setTimeout(done, 40));
    expect(deliver).toHaveBeenCalledTimes(1);
    expect(locks.isHeld(LOCK)).toBe(true);
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });

    // The reader tells the app again.
    owner.deliver();
    await vi.waitFor(() => expect(owner.view().delivery).toBe("delivered"));
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(deliver).toHaveBeenLastCalledWith(SENDER, { result: HASH });
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: true });
    expect(views.map((view) => view.delivery)).toEqual(["pending", "delivering", "failed", "delivering", "delivered"]);
  });

  it("finishes on its own once no page shows it, even when the outcome comes after the page left", async () => {
    refuseTheHash();
    const deliver = authApi(false, true);
    const owner = ownSubmission(REQUEST, await claim(), SENDER, deliver, RETRIES);
    // The page that claimed it is left while the call is with the relayer.
    owner.subscribe(() => {})();
    owner.settle(SENT);
    await vi.waitFor(() => expect(owner.view().delivery).toBe("delivered"));
    expect(deliver).toHaveBeenCalledTimes(2);
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: true });
  });

  describe("when the app refuses an outcome no page shows", () => {
    let deliver: ReturnType<typeof authApi>;
    let owner: SubmissionOwner;

    beforeEach(async () => {
      refuseTheHash();
      deliver = authApi();
      owner = ownSubmission(REQUEST, await claim(), SENDER, deliver, RETRIES);
      owner.settle(SENT);
      // The refusal lands without a turn of the timers, so the first retry isn't due yet.
      for (let turn = 0; turn < 100 && owner.view().delivery !== "failed"; turn += 1) await Promise.resolve();
      expect(owner.view().delivery).toBe("failed");
    });

    describe("and a page shows it before the first retry is due", () => {
      beforeEach(async () => {
        owner.subscribe(() => {});
        await new Promise((done) => setTimeout(done, 40));
      });

      it("should retry nothing on its own", () => {
        expect(deliver).toHaveBeenCalledTimes(1);
      });

      it("should keep the lock", () => {
        expect(locks.isHeld(LOCK)).toBe(true);
      });
    });
  });

  it("lets go after a bounded number of attempts once no page shows it, so another page can recover", async () => {
    refuseTheHash();
    const deliver = authApi();
    const owner = ownSubmission(REQUEST, await claim(), SENDER, deliver, RETRIES);
    const unsubscribe = owner.subscribe(() => {});
    owner.settle(SENT);
    await vi.waitFor(() => expect(owner.view().delivery).toBe("failed"));
    unsubscribe();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(deliver).toHaveBeenCalledTimes(1 + RETRIES.length);
    expect(submissionOwner(REQUEST)).toBeNull();
    // What is left is the claim record without an outcome: the next page to take the lock calls it unknown.
    expect(readRelayedSubmission(REQUEST)).toMatchObject({ outcome: null, delivered: false });
  });

  it("forgets the record and lets go when nothing was posted", async () => {
    const owner = ownSubmission(REQUEST, await claim(), SENDER, authApi(), RETRIES);
    owner.abandon();
    await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
    expect(readRelayedSubmission(REQUEST)).toBeNull();
    expect(submissionOwner(REQUEST)).toBeNull();
  });

  it("tells a page following it why it let go, so that page doesn't wait on it", async () => {
    for (const why of ["answered", "released"] as const) {
      const owner = ownSubmission(REQUEST, await claim(), SENDER, authApi(), RETRIES);
      const views: OwnerView[] = [];
      owner.subscribe((view) => views.push(view));
      owner.abandon(why);
      expect(views.at(-1)?.abandoned).toBe(why);
      expect(owner.view().settlement).toBeNull();
      await vi.waitFor(() => expect(locks.isHeld(LOCK)).toBe(false));
      // Once let go, nothing more is recorded or told.
      owner.settle({ outcome: { result: "0x" }, ending: "sent" });
      expect(owner.view().settlement).toBeNull();
      expect(readRelayedSubmission(REQUEST)).toBeNull();
    }
  });
});
