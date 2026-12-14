// Where a browser wallet's signing-intent mismatches are counted (`intentProvider.ts`). Its own module, with no
// runtime imports, so a host can set the reporter at start-up without loading the checks.
import type { BoundKind, MismatchReason, SigningIntent } from "./signingIntent";

/** A browser wallet's mismatch, as it is reported: which operation, which typed data, which part. Never a value. */
export interface IntentMismatchReport {
  readonly intent: SigningIntent["kind"] | "unknown";
  readonly kind: BoundKind;
  readonly reason: MismatchReason | "unconfirmed" | "spent" | "account";
}

let reporter: ((report: IntentMismatchReport) => void) | null = null;

/** Where the mismatches go: the host sets it once (Sites: its telemetry); null unsets it. */
export function setIntentMismatchReporter(report: ((report: IntentMismatchReport) => void) | null): void {
  reporter = report;
}

/** Hands one mismatch to the reporter, if one is set. A reporter that fails never stops the wallet being asked. */
export function reportIntentMismatch(report: IntentMismatchReport): void {
  try {
    reporter?.(report);
  } catch {
    // Counting is best effort; the request goes on either way.
  }
}
