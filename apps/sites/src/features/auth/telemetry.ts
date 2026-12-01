// from: auth@e081cc6:src/hooks/useAnalytics.ts (trackLoginClick, trackLoginSuccess with identifyUser),
//       src/shared/utils/errorHandler.ts (Login Error: `error`, `context`), src/shared/onboarding/trackCheckpoint.ts,
//       src/components/EmailLoginModal/useEmailOtp.ts (the OTP events), src/modules/analytics/types.ts (the names).
// decentraland/auth is Apache-2.0.
// The sign-in pages' events, with upstream's names and properties, to the auth dapp's own Segment source: the warehouse
// reads the sign-in funnel there. No personal data is sent yet: whether these events may carry the wallet (upstream's
// `eth_address`, its identify, the checkpoint's identifier) or the e-mail is still to be decided, so they carry neither,
// and the auth source drops any userId and identify on its own (core/lib/telemetry/track.ts). Failures are sent as a
// category, never as the provider's text, which can carry either.
import { useEffect, useMemo } from "react";

import { lookupSession } from "@/core/lib/telemetry/page-view";
import { createTelemetryClient } from "@/core/lib/telemetry/track";

import type { ConnectionOption } from "./login/options";

/** Upstream's `ConnectionType`: a browser or phone wallet is web3, an email or social account web2. */
export type LoginType = "web3" | "web2";

/** Where a sign-in failed: the page's own names for its steps. */
export type LoginErrorContext = "Social sign-in" | "Social sign-in return" | "Browser wallet sign-in" | "WalletConnect sign-in";

/**
 * What a failure is reported as: one of a few categories, with `unknown` for the rest. A provider's own text (an OTP
 * refusal, an OAuth error, a wallet's detail) can carry an email or an account address, so it never leaves the page.
 */
export type AuthErrorCategory =
  | "user_rejected"
  | "pending_request"
  | "wallet_locked"
  | "signature_unsupported"
  | "network"
  | "timeout"
  | "rate_limited"
  | "expired"
  | "invalid_code"
  | "not_configured"
  | "unknown";

/** The category of a sign-in failure, read from its code, its name and its text, here in the page. */
export function authErrorCategory(error: unknown): AuthErrorCategory {
  const failure = (error && typeof error === "object" ? error : {}) as { code?: unknown; name?: unknown; message?: unknown };
  if (failure.code === 4001 || failure.code === "ACTION_REJECTED") return "user_rejected";
  if (failure.code === -32002) return "pending_request";
  if (failure.code === 4200 || failure.code === -32601) return "signature_unsupported";
  if (failure.name === "ErrorUnlockingWallet") return "wallet_locked";
  if (failure.name === "TimeoutError") return "timeout";
  const text = (typeof error === "string" ? error : typeof failure.message === "string" ? failure.message : "").toLowerCase();
  if (/user (rejected|denied|cancell?ed)|rejected the request|access_denied/.test(text)) return "user_rejected";
  if (/failed to fetch|network|offline|internet connection/.test(text)) return "network";
  if (/timed? ?out/.test(text)) return "timeout";
  if (/too many|rate limit/.test(text)) return "rate_limited";
  if (/expired/.test(text)) return "expired";
  if (/(invalid|incorrect|wrong).*(code|otp)|(code|otp).*(invalid|incorrect|wrong)/.test(text)) return "invalid_code";
  if (/not configured/.test(text)) return "not_configured";
  return "unknown";
}

export type AuthTracker = {
  /** `Click Login Button`: a sign-in method picked. */
  loginClick(method: ConnectionOption, type: LoginType): void;
  /** `Login Success`: a session made. The account isn't sent until the decision on personal data. */
  loginSuccess(account: string, type: LoginType, method?: ConnectionOption): void;
  /** `Login Error`: a sign-in that failed, as its category (authErrorCategory), and where. */
  loginError(error: unknown, context: LoginErrorContext): void;
  /** `Onboarding Checkpoint` 2 reached, without its identifier until the decision on personal data. */
  checkpointReached(account: string, method: ConnectionOption | "social"): void;
  otpVerified(): void;
  /** `OTP Verification Failure`, as the failure's category. */
  otpFailed(error: unknown): void;
  otpResent(): void;
};

const NOTHING: AuthTracker = {
  loginClick() {},
  loginSuccess() {},
  loginError() {},
  checkpointReached() {},
  otpVerified() {},
  otpFailed() {},
  otpResent() {},
};

/** The tracker for a visitor's session id (`sid`, also Sites' anonymous id), or one that sends nothing without one. */
export function authTracker(sid: string): AuthTracker {
  if (!sid) return NOTHING;
  // No userId: the auth source names no wallet (see the note at the top).
  const client = createTelemetryClient({ source: "auth", anonymousId: sid });
  return {
    loginClick: (method, type) => client.track("Click Login Button", { method, type }),
    loginSuccess: (_account, type, method) => client.track("Login Success", { type, ...(method ? { method } : {}) }),
    loginError: (error, context) => client.track("Login Error", { error: authErrorCategory(error), context }),
    checkpointReached: (_account, method) =>
      client.track("Onboarding Checkpoint", { checkpointId: 2, action: "reached", source: "auth", metadata: { loginMethod: method } }),
    otpVerified: () => client.track("OTP Verification Success", {}),
    otpFailed: (error) => client.track("OTP Verification Failure", { error: authErrorCategory(error) }),
    otpResent: () => client.track("OTP Resend", {}),
  };
}

type Deferred = AuthTracker & { start(): void };

/**
 * A tracker that sends once the visitor's session is known (`/internal/session`, one lookup per document, shared): the
 * sign-in pages also render outside the site's router, where the root loader's data isn't there to read. Calls keep
 * their order, and none is lost while the lookup runs; with no session they send nothing.
 */
function sessionTracker(): Deferred {
  let ready: Promise<AuthTracker> | null = null;
  const start = () =>
    (ready ??= lookupSession().then((session) => (session ? authTracker(session.sid) : NOTHING)));
  const later =
    <K extends keyof AuthTracker>(name: K) =>
    (...args: Parameters<AuthTracker[K]>) => {
      void start().then((tracker) => (tracker[name] as (...a: Parameters<AuthTracker[K]>) => void)(...args));
    };
  return {
    start: () => void start(),
    loginClick: later("loginClick"),
    loginSuccess: later("loginSuccess"),
    loginError: later("loginError"),
    checkpointReached: later("checkpointReached"),
    otpVerified: later("otpVerified"),
    otpFailed: later("otpFailed"),
    otpResent: later("otpResent"),
  };
}

/**
 * The page's tracker: the same anonymous id Sites uses (the session id) and the verified wallet, if any. The lookup
 * starts on mount, so a sign-in that ends in a redirect finds it done and its success leaves before the page does.
 */
export function useAuthTracker(): AuthTracker {
  const tracker = useMemo(sessionTracker, []);
  useEffect(() => tracker.start(), [tracker]);
  return tracker;
}
