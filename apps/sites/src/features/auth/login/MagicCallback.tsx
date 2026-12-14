// from: auth@e081cc6:src/components/Pages/CallbackPage/CallbackPage.tsx (logInAndRedirect: a cancelled provider and a
//       consumed OAuth session go back to sign-in, anything else shows the error with Try Again)
// decentraland/auth is Apache-2.0.
// Where Magic returns a reader after Google, Apple, Discord or X: the account signs a session, which is kept here and
// shared with decentraland.org's dapps, and the reader goes on to the page they signed in from.

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { readStoredReferrer, signInReferrer } from "@/core/lib/referrer";
import { setIdentity } from "@/data/lib/auth/session";
import { attributeInvitedSignIn } from "@/data/lib/catalyst/social/referrals";
import { useAuthTracker } from "../telemetry";
import type { AuthIdentity } from "@/data/lib/auth/types";

import type { ConnectionState } from "./flow";
import type { ConnectionOption } from "./options";
import { ConnectionModal } from "./LoginModals";
import { MALFORMED_MOBILE_LINK, MOBILE_IDENTITY_MS, mobilePath, type MobileSignIn } from "../mobile/mobile-flow";
import {
  claimMagicReturn,
  finishMagicSignIn,
  isConsumedSession,
  mobileSignInFromState,
  referrerFromState,
  returnFromState,
  socialMethodFromState,
} from "./magic";
import { loginPath, safeRedirectTarget } from "./redirect";

function isFramed(): boolean {
  try {
    return window.top !== window.self;
  } catch {
    return true;
  }
}

type MagicCallbackProps = {
  magicApiKey: string | null;
  /**
   * The end of a mobile app's sign-in (the return carries one, see mobile-flow): its session, signed for the app's
   * three months and not kept here, goes to this view, which hands it to the app.
   */
  /** The mobile app's handoff, which calls `onHandedOff` once the app has the session: the sign-in's success. */
  mobileHandoff?: (identity: AuthIdentity, signIn: MobileSignIn, onHandedOff: () => void) => ReactNode;
};

export default function MagicCallback({ magicApiKey, mobileHandoff }: MagicCallbackProps) {
  const [state, setState] = useState<ConnectionState>("validating");
  const [detail, setDetail] = useState<string | null>(null);
  const [handoff, setHandoff] = useState<{ identity: AuthIdentity; signIn: MobileSignIn; method: ConnectionOption | null } | null>(
    null,
  );
  const started = useRef(false);
  const returnTo = useRef("/");
  const referrer = useRef<string | null>(null);
  const mobile = useRef<MobileSignIn | null>(null);
  const tracker = useAuthTracker();

  // A mobile app's sign-in starts again at /auth/mobile, for the same request; the site's at its sign-in page.
  const backToSignIn = useCallback(
    () =>
      window.location.replace(
        mobile.current ? mobilePath(mobile.current) : loginPath(returnTo.current, { referrer: referrer.current }),
      ),
    [],
  );

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    const params = new URLSearchParams(window.location.search);
    returnTo.current = safeRedirectTarget(returnFromState(params.get("state")), new URL(window.location.href));
    referrer.current = signInReferrer(params, referrerFromState(params.get("state"))) ?? readStoredReferrer();
    const fromState = mobileHandoff ? mobileSignInFromState(params.get("state")) : null;
    mobile.current = fromState === "malformed" ? null : fromState;
    const error = params.get("error");
    // Only the return of a sign-in this tab started finishes, once. Anything else (a cancel at the provider, a bookmark,
    // the history, a crafted link) must not sign in whatever Magic session this browser still holds.
    const claimed = claimMagicReturn(params.get("state"));
    if (error === "access_denied" || !claimed) {
      backToSignIn();
      return;
    }
    // A mobile return finishes only for a request id that is one, and only in a page of its own: its confirmation
    // releases the app's session, so another page must not be able to frame it (the route's headers say so too).
    if (fromState === "malformed") {
      setDetail(MALFORMED_MOBILE_LINK);
      setState("error-generic");
      return;
    }
    if (mobile.current && isFramed()) {
      setDetail("Open this sign-in in its own tab, not inside another page.");
      setState("error-generic");
      return;
    }
    if (error) {
      setDetail(params.get("error_description") || null);
      setState("error-generic");
      return;
    }
    if (!magicApiKey) {
      setDetail("Social sign-in is not configured on this site.");
      setState("error-generic");
      return;
    }
    void (async () => {
      try {
        const signIn = mobile.current;
        if (signIn) {
          const identity = await finishMagicSignIn(magicApiKey, MOBILE_IDENTITY_MS, { requireRedirectResult: true });
          // The success is counted once the app has the session, with the method picked, as upstream's mobile callback.
          setHandoff({ identity, signIn, method: socialMethodFromState(params.get("state")) });
          return;
        }
        const identity = await finishMagicSignIn(magicApiKey);
        // Count success once the provider's return made the account known.
        tracker.loginSuccess(identity.signer, "web2");
        setIdentity(identity);
        setState("redirecting");
        if (referrer.current) await attributeInvitedSignIn(identity, referrer.current);
        window.location.assign(returnTo.current);
      } catch (err) {
        if (isConsumedSession(err)) {
          backToSignIn();
          return;
        }
        tracker.loginError(err instanceof Error ? err.message : "Unknown error", "Social sign-in return");
        setDetail(err instanceof Error ? err.message : null);
        setState("error-generic");
      }
    })();
  }, [backToSignIn, magicApiKey, mobileHandoff, tracker]);

  if (handoff && mobileHandoff) {
    const { identity, method } = handoff;
    return <>{mobileHandoff(identity, handoff.signIn, () => tracker.loginSuccess(identity.signer, "web2", method ?? undefined))}</>;
  }

  return <ConnectionModal state={state} detail={detail} pairing={null} onClose={backToSignIn} onTryAgain={backToSignIn} />;
}
