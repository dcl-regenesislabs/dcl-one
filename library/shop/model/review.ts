// The buyer's confirmation of what they reviewed, for one attempt. Every Shop function that starts a wallet or relay action
// (an approval, a sale, a credit authorization, a pack checkout) takes one, and reads it right before the action starts:
// after any account or chain read, and again after every wait on the wallet. A path without one doesn't compile.

/** Whether the attempt it stands for may still start an action. */
export interface ReviewToken {
  live(): boolean;
}

/**
 * One confirmation: live until it is revoked (the review it was for changed, its screen closed, the buyer cancelled), and
 * never live again. A change undone later doesn't bring it back: a later attempt takes a new confirmation and a new token.
 */
export interface ReviewAttempt extends ReviewToken {
  revoke(): void;
}

export function reviewAttempt(): ReviewAttempt {
  let live = true;
  return {
    live: () => live,
    revoke: () => {
      live = false;
    },
  };
}

/** A token that is never live: what reads (no action) are handed, so an action reached by mistake starts nothing. */
export const NO_REVIEW: ReviewToken = { live: () => false };

/** Live while `review` is and `also` holds (the same account, terms still agreed): read together, each time. */
export function liveWhile(review: ReviewToken, also: () => boolean): ReviewToken {
  return { live: () => review.live() && also() };
}

/** The action was not started: the review it was confirmed for ended first. Nothing of it was signed for or sent. */
export class ReviewEndedError extends Error {
  constructor(message = "This purchase changed or was closed before this step, so nothing more was sent.") {
    super(message);
    this.name = "ReviewEndedError";
  }
}

/** Throws `ReviewEndedError` unless `review` is still live. */
export function assertReviewLive(review: ReviewToken): void {
  if (!review.live()) throw new ReviewEndedError();
}
