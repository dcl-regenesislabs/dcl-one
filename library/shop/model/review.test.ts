import { describe, expect, it } from "vitest";

import { assertReviewLive, liveWhile, NO_REVIEW, ReviewEndedError, reviewAttempt } from "./review";

describe("a review token", () => {
  it("is live until revoked, and never again", () => {
    const attempt = reviewAttempt();
    expect(attempt.live()).toBe(true);
    attempt.revoke();
    expect(attempt.live()).toBe(false);
    expect(() => assertReviewLive(attempt)).toThrow(ReviewEndedError);
  });

  it("combined with a condition, is live only while both are", () => {
    const attempt = reviewAttempt();
    let agreed = true;
    const both = liveWhile(attempt, () => agreed);
    expect(both.live()).toBe(true);
    agreed = false;
    expect(both.live()).toBe(false);
    agreed = true;
    attempt.revoke();
    expect(both.live()).toBe(false);
  });

  it("for reads, is never live", () => {
    expect(NO_REVIEW.live()).toBe(false);
  });
});
