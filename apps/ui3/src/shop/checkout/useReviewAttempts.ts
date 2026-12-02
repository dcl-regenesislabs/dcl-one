import { useLayoutEffect, useMemo, useRef } from "react";

import { reviewAttempt, type ReviewAttempt } from "@shop/model/review";

export type ReviewAttempts = {
  /** A new token for the confirmation just given, revoking the one before. Already revoked while the review has ended. */
  begin(): ReviewAttempt;
  /** Revokes the current token (a cancel): what it started goes no further. */
  end(): void;
};

/**
 * A screen's review tokens (`@shop/model/review`). Each confirmation begins one, and it is revoked on the first change of the
 * review it was for (`ended`), on `end()`, and when the screen goes. A change undone later doesn't bring it back.
 */
export function useReviewAttempts(ended = false): ReviewAttempts {
  const current = useRef<ReviewAttempt | null>(null);
  const endedNow = useRef(ended);
  // Set as the page commits, so an action whose wallet answers at once already reads it.
  useLayoutEffect(() => {
    endedNow.current = ended;
    if (ended) current.current?.revoke();
  }, [ended]);
  useLayoutEffect(
    () => () => {
      current.current?.revoke();
    },
    [],
  );
  return useMemo(
    () => ({
      begin() {
        current.current?.revoke();
        const attempt = reviewAttempt();
        if (endedNow.current) attempt.revoke();
        current.current = attempt;
        return attempt;
      },
      end() {
        current.current?.revoke();
        current.current = null;
      },
    }),
    [],
  );
}
