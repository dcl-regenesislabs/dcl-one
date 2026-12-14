// Counts the browser wallets' signing-intent mismatches (`@shop/market/lib/intentProvider`, through `intentReports`):
// a browser wallet is asked even when the typed data differs from what the account confirmed, and each such request is
// one `signing_intent_mismatch` event. Refusing them too waits until the count stays at zero for a release.
import { setIntentMismatchReporter, type IntentMismatchReport } from "@shop/market/lib/intentReports";

import { lookupSession } from "@/core/lib/telemetry/page-view";
import { track } from "@/core/lib/telemetry/track";

type Session = () => Promise<{ sid: string } | null>;

/** One event per mismatch, with the three names the report carries: no address, amount, token or id. */
export function reportSigningIntentMismatch(report: IntentMismatchReport, session: Session = lookupSession): void {
  void session()
    .then((found) => {
      if (!found) return;
      track(
        "signing_intent_mismatch",
        { intent_kind: report.intent, typed_kind: report.kind, reason: report.reason },
        { sid: found.sid },
      );
    })
    .catch(() => {});
}

/** Sets the reporter for this page; the returned function unsets it. */
export function installSigningIntentReporter(): () => void {
  setIntentMismatchReporter((report) => reportSigningIntentMismatch(report));
  return () => setIntentMismatchReporter(null);
}
