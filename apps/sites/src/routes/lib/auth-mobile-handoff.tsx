// from: auth@e081cc6:src/components/Pages/MobileAuthPage/MobileAuthSuccess.tsx (a three-second countdown into the app,
//       "Could not open …" with Try Again), MobileAuthPage.tsx and MobileCallbackPage.tsx (POST /identities with
//       isMobile and the app's authRequestId), src/modules/translations/en.json (mobile_auth)
// decentraland/auth is Apache-2.0.
// The end of the mobile app's sign-in, from /auth/mobile or from /auth/callback after a social provider: the session the
// player signed is posted for the app, then the page opens the app on it.

import { Button } from "@dcl/one-ui";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { readStoredReferrer } from "@/core/lib/referrer";
import { postIdentityHandoff } from "@/data/lib/auth/deeplink-identity";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { attributeInvitedSignIn } from "@/data/lib/catalyst/social/referrals";
import { t } from "@/features/auth/login/copy";
import type { MobileSignIn } from "@/features/auth/mobile/mobile-flow";

import { handoffWithDeadline } from "./auth-api-client";
import { getSigninDeeplink, launchDeepLink } from "./auth-deeplink";
import styles from "./auth-mobile.module.css";

/** The app the handoff opens, as upstream names it for the mobile targets. */
export const MOBILE_APP_NAME = "Decentraland Mobile App";
const COUNTDOWN_SECONDS = 3;

type Props = {
  identity: AuthIdentity;
  signIn: MobileSignIn;
  authApiUrl: string;
  /** Back to the start of the mobile sign-in, for the same request. */
  onStartOver: () => void;
  /** Called once, when the session has been posted for the app: the sign-in's success, as upstream counts it. */
  onHandedOff?: () => void;
};

type Step =
  | { kind: "confirm" }
  | { kind: "posting" }
  | { kind: "post_failed"; message: string }
  | { kind: "opening"; identityId: string }
  | { kind: "not_opened"; identityId: string };

const APP = { explorerText: MOBILE_APP_NAME };

/**
 * One step of the handoff: its heading is the page's, and takes focus when the step changes (not on the first step, so
 * the page doesn't jump on load), so a screen reader reads where the sign-in is.
 */
function HandoffStep({ step, title, children }: { step: string; title: string; children: ReactNode }) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    if (step !== "confirm") heading.current?.focus();
  }, [step]);
  return (
    <div className={styles.page}>
      <section className={styles.card} aria-labelledby="mobile-handoff-title">
        <h1 id="mobile-handoff-title" ref={heading} tabIndex={-1} className={styles.title}>
          {title}
        </h1>
        {children}
      </section>
    </div>
  );
}

export function MobileHandoff({ identity, signIn, authApiUrl, onStartOver, onHandedOff }: Props) {
  // Nothing is posted before the player confirms: the link that opened the sign-in names the request the session is
  // bound to, so a link from someone else would hand this account to their app.
  const [step, setStep] = useState<Step>({ kind: "confirm" });
  const posting = useRef(false);
  const handedOff = useRef(false);

  const post = useCallback(async () => {
    // Once at a time: each post makes an identity on the server.
    if (posting.current) return;
    posting.current = true;
    setStep({ kind: "posting" });
    try {
      const { identityId } = await handoffWithDeadline((opts) =>
        postIdentityHandoff(identity, authApiUrl, { ...opts, isMobile: true, authRequestId: signIn.authRequestId ?? undefined }),
      );
      const referrer = readStoredReferrer();
      // Not awaited: it never throws, and the app opens after a countdown.
      if (referrer) void attributeInvitedSignIn(identity, referrer);
      setStep({ kind: "opening", identityId });
      if (!handedOff.current) {
        handedOff.current = true;
        onHandedOff?.();
      }
    } catch (err) {
      setStep({ kind: "post_failed", message: err instanceof Error && err.message ? err.message : t("mobile_handoff.unknown_error") });
    } finally {
      posting.current = false;
    }
  }, [identity, authApiUrl, signIn.authRequestId, onHandedOff]);

  const onFailed = useCallback(() => setStep((s) => (s.kind === "opening" ? { kind: "not_opened", identityId: s.identityId } : s)), []);
  const onRetry = useCallback(() => setStep((s) => (s.kind === "not_opened" ? { kind: "opening", identityId: s.identityId } : s)), []);

  if (step.kind === "confirm" || step.kind === "posting") {
    const busy = step.kind === "posting";
    return (
      <HandoffStep step="confirm" title={t("mobile_handoff.title", APP)}>
        <p className={styles.text}>{t("mobile_handoff.signed_in_as")}</p>
        <p className={`${styles.text} ${styles.account}`}>{identity.signer}</p>
        <p className={styles.text}>{t("mobile_handoff.confirm", APP)}</p>
        <p className={styles.text} role="status">
          {busy ? t("mobile_handoff.posting", APP) : null}
        </p>
        <div className={styles.actions}>
          <Button size="lg" loading={busy} disabled={busy} onClick={() => void post()}>
            {t("mobile_handoff.continue")}
          </Button>
          <Button size="lg" variant="text" disabled={busy} onClick={onStartOver}>
            {t("mobile_handoff.use_another_account")}
          </Button>
        </div>
      </HandoffStep>
    );
  }

  if (step.kind === "post_failed") {
    return (
      <HandoffStep step={step.kind} title={t("mobile_handoff.post_failed_title")}>
        <p className={styles.text}>{t("mobile_handoff.post_failed")}</p>
        <p className={`${styles.text} ${styles.error}`} role="alert">
          {step.message}
        </p>
        <div className={styles.actions}>
          <Button size="lg" onClick={() => void post()}>
            {t("mobile_handoff.try_again")}
          </Button>
        </div>
      </HandoffStep>
    );
  }

  return (
    <OpenApp
      deepLinkUrl={getSigninDeeplink(undefined, step.identityId, false, signIn.authRequestId)}
      failed={step.kind === "not_opened"}
      onFailed={onFailed}
      onRetry={onRetry}
      onStartOver={onStartOver}
    />
  );
}

function OpenApp({
  deepLinkUrl,
  failed,
  onFailed,
  onRetry,
  onStartOver,
}: {
  deepLinkUrl: string;
  failed: boolean;
  onFailed: () => void;
  onRetry: () => void;
  onStartOver: () => void;
}) {
  const [countdown, setCountdown] = useState(COUNTDOWN_SECONDS);
  const launching = useRef(false);
  // The countdown opens the app once; after that only a click does (Return to…, or Try again's new countdown).
  const autoLaunched = useRef(false);

  const launch = useCallback(async () => {
    if (launching.current) return;
    launching.current = true;
    const opened = await launchDeepLink(deepLinkUrl);
    launching.current = false;
    if (!opened) onFailed();
  }, [deepLinkUrl, onFailed]);

  // The tick stays pure; the launch is the effect below, so a doubled updater can't open the app twice.
  useEffect(() => {
    if (failed) return;
    const interval = setInterval(() => setCountdown((n) => (n <= 0 ? 0 : n - 1)), 1000);
    return () => clearInterval(interval);
  }, [failed]);

  useEffect(() => {
    if (failed || countdown !== 0 || autoLaunched.current) return;
    autoLaunched.current = true;
    void launch();
  }, [countdown, failed, launch]);

  if (failed) {
    return (
      <HandoffStep step="not_opened" title={t("mobile_auth.could_not_open", APP)}>
        <p className={styles.text}>{t("mobile_auth.app_not_launched", APP)}</p>
        <div className={styles.actions}>
          <Button
            size="lg"
            onClick={() => {
              autoLaunched.current = false;
              setCountdown(COUNTDOWN_SECONDS);
              onRetry();
            }}
          >
            {t("mobile_handoff.try_again")}
          </Button>
          <Button size="lg" variant="text" onClick={onStartOver}>
            {t("mobile_handoff.sign_in_again")}
          </Button>
        </div>
      </HandoffStep>
    );
  }

  return (
    <HandoffStep step="opening" title={t("mobile_auth.sign_in_successful")}>
      <p className={styles.text} role="status">
        {countdown > 0
          ? t("mobile_auth.redirect_countdown", { ...APP, countdown: String(countdown) })
          : t("mobile_auth.redirecting", APP)}
      </p>
      <div className={styles.actions}>
        <Button size="lg" onClick={() => void launch()}>
          {t("mobile_auth.return_to", APP)}
        </Button>
      </div>
    </HandoffStep>
  );
}
