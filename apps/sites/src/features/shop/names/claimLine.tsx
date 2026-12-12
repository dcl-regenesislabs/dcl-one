// What the NAME field shows under it (name-claim-input), for the NAME's status: why it can't be claimed, with the
// action left to the visitor, or a line under the counter.
import type { ReactNode } from "react";
import { Link } from "react-router";

import { GeneralExternalLink } from "@dcl/one-ui";
import { NAME_MIN_LENGTH } from "./names";

export type NameClaimStatus =
  | { kind: "idle" | "checking" | "available" | "taken" | "banned" | "error" }
  | { kind: "invalid"; text: string };

/** A taken NAME's error while the Marketplace is on: the longest error the field shows, so its space is kept. */
export const NAME_TAKEN_TEXT = "This NAME is taken. Choose another NAME or make an offer to the owner.";

export type NameClaimLine = {
  /** A NAME that can't be claimed: the field takes the error ring. */
  invalid: boolean;
  error?: string;
  action?: ReactNode;
  message?: string;
};

export function nameClaimLine(
  status: NameClaimStatus,
  value: string,
  { marketplace, resaleHref, retry }: { marketplace: boolean; resaleHref: string; retry: () => void },
): NameClaimLine {
  switch (status.kind) {
    case "banned":
      return { invalid: true, error: "This NAME is not available." };
    case "taken":
      // An offer to the owner is a Marketplace bid (market/access.tsx); without it, only another NAME.
      return marketplace
        ? {
            invalid: true,
            error: NAME_TAKEN_TEXT,
            action: (
              <Link to={resaleHref}>
                Make offer
                <GeneralExternalLink size={14} aria-hidden="true" />
              </Link>
            ),
          }
        : { invalid: true, error: "This NAME is taken. Choose another NAME." };
    case "error":
      return {
        invalid: false,
        error: "We couldn’t check that NAME right now.",
        action: (
          <button type="button" onClick={retry}>
            Try again
          </button>
        ),
      };
    case "checking":
      return { invalid: false, message: "Checking availability…" };
    case "invalid":
      return { invalid: false, message: status.text };
    case "idle":
      return value.length > 0 && value.length < NAME_MIN_LENGTH ? { invalid: false, message: `Names must be at least ${NAME_MIN_LENGTH} characters.` } : { invalid: false };
    case "available":
      return { invalid: false };
  }
}
