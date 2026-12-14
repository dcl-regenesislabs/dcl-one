// from: auth@e081cc6:src/components/Pages/LoginPage/LoginPage.tsx (the page: rotating backdrop, the email box, the
//       wallet options and their modals), src/components/Connection/{Connection,ConnectionPrimaryButton,
//       ConnectionOption/ConnectionOption,EmailInput/EmailInput}.tsx, src/shared/email.ts (isEmailValid)
// decentraland/auth is Apache-2.0.
// decentraland.org's sign-in, on this site: Google, Apple, Discord and X through Magic, email codes through thirdweb,
// browser and phone wallets directly; every session lasts a month, as upstream's. Upstream's Fortmatic option goes
// through decentraland-connect, which this site does not carry, so the page does not offer it.

import { dclLogoUrl as logo, DesktopLogin, Button, Tooltip } from "@dcl/one-ui";
import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type FormEvent, type ReactNode } from "react";


import { readStoredReferrer, storeReferrer } from "@/core/lib/referrer";
import { checkClockSync } from "@/data/lib/auth/clock-sync";
import { useAuth } from "@/data/lib/auth/context";
import { isIdentityExpired } from "@/data/lib/auth/expiry";
import { beginShellBrowserSignIn, isDesktopShell } from "@/data/lib/auth/native-shell";
import { getIdentity, getSuspendedWalletSigner, setBrowserWalletIdentity } from "@/data/lib/auth/session";
import { browserWalletRdnsFor } from "@/data/lib/auth/signin-kind";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { browserWalletProvider, getConnectedAddress, selectWallet } from "@/data/lib/auth/wallet";
import { attributeInvitedSignIn } from "@/data/lib/catalyst/social/referrals";

import type { MobileSignIn } from "../mobile/mobile-flow";
import { isTestAuthEmail, sendTestAuthCode, verifyTestAuthCode, type TestAuthConfig } from "../mobile/test-auth";

import appleIcon from "./assets/apple.svg?url";
import coinbaseIcon from "./assets/coinbase.svg?url";
import discordIcon from "./assets/discord.svg?url";
import googleIcon from "./assets/google.svg?url";
import background1 from "./assets/image-new1.webp?url";
import background2 from "./assets/image-new2.webp?url";
import background3 from "./assets/image-new3.webp?url";
import background4 from "./assets/image-new4.webp?url";
import background5 from "./assets/image-new5.webp?url";
import background6 from "./assets/image-new6.webp?url";
import metamaskIcon from "./assets/metamask.svg?url";
import walletConnectIcon from "./assets/wallet-connect.png?url";
import xIcon from "./assets/x.svg?url";
import { t } from "./copy";
import { failureState, hasMetaMask, signInWithBrowserWallet, walletFor, type ConnectionState } from "./flow";
import { ClockSyncModal, ConnectionModal, EmailLoginModal, type PairingCode } from "./LoginModals";
import { rememberEmail, SESSION_MS, startMagicSignIn } from "./magic";
import styles from "./LoginPage.module.css";
import {
  layoutOffers,
  layoutOptions,
  OPTION_TITLES,
  optionSetFor,
  signInOptionsMode,
  SOCIAL_OPTIONS,
  type ConnectionOption,
} from "./options";
import { safeRedirectTarget } from "./redirect";
import { useAuthTracker, type LoginType } from "../telemetry";

const BACKGROUNDS = [background1, background2, background3, background4, background5, background6];
const ROTATE_MS = 5_000;

const ICONS: Record<ConnectionOption, string | null> = {
  metamask: metamaskIcon,
  coinbase: coinbaseIcon,
  "wallet-connect": walletConnectIcon,
  google: googleIcon,
  apple: appleIcon,
  discord: discordIcon,
  x: xIcon,
  email: null,
};

const EMAIL_PATTERN =
  /^[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)+$/;

export function isEmailValid(email: string): boolean {
  return EMAIL_PATTERN.test(email);
}

const FADE_MS = 1_000;

/**
 * Two stacked layers cross-fade every five seconds. The hidden one already holds the next picture, so it has loaded by
 * its turn; the layer that faded out takes the picture after that once its fade is over.
 */
function Backdrop() {
  const [layers, setLayers] = useState<{ front: 0 | 1; images: [number, number] }>({ front: 0, images: [0, 1] });
  useEffect(() => {
    let refill: ReturnType<typeof setTimeout> | undefined;
    const timer = setInterval(() => {
      setLayers(({ front, images }) => ({ front: front === 0 ? 1 : 0, images }));
      refill = setTimeout(() => {
        setLayers(({ front, images }) => {
          const behind: 0 | 1 = front === 0 ? 1 : 0;
          const next: [number, number] = [...images];
          next[behind] = (images[front] + 1) % BACKGROUNDS.length;
          return { front, images: next };
        });
      }, FADE_MS);
    }, ROTATE_MS);
    return () => {
      clearInterval(timer);
      clearTimeout(refill);
    };
  }, []);
  return (
    <div className={styles.backgrounds} aria-hidden="true">
      {layers.images.map((image, layer) => (
        <div
          key={layer}
          className={styles.background}
          data-visible={layer === layers.front}
          style={{ backgroundImage: `url("${BACKGROUNDS[image]}")` } as CSSProperties}
        />
      ))}
    </div>
  );
}

// Mounted on hover or keyboard focus, so the closed tip is not read with the option, and Escape closes it. While open
// it describes the option, unless it only repeats the option's name (`names`).
function Tip({
  text,
  names = false,
  children,
}: {
  text: string;
  names?: boolean;
  children: (anchor: (node: HTMLButtonElement | null) => void) => ReactNode;
}) {
  const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null);
  return (
    <Tooltip label={text} side="top" surface="dark-bold" maxWidth={300} keepInViewport anchor={anchor} labelChild={names}>
      {children(setAnchor)}
    </Tooltip>
  );
}

type OptionProps = { option: ConnectionOption; busy: boolean; metamask: boolean; onConnect: (o: ConnectionOption) => void };

function PrimaryOption({ option, busy, metamask, onConnect }: OptionProps) {
  const missingMetaMask = option === "metamask" && !metamask;
  const button = (ref?: (node: HTMLButtonElement | null) => void) => (
    <button
      ref={ref}
      type="button"
      className={`${styles.button} ${styles.primary}`}
      // Without the extension the option stays focusable, so a keyboard reaches the tip that says why it is off.
      disabled={busy}
      aria-disabled={missingMetaMask || undefined}
      onClick={() => {
        if (!missingMetaMask) onConnect(option);
      }}
      data-testid={`primary-${option}-button`}
    >
      <span className={styles.primaryIcon} aria-hidden="true">
        <svg viewBox="0 0 32 32" width="35" height="35">
          <image href={ICONS[option] ?? ""} width="32" height="32" />
        </svg>
      </span>
      <span>{t("connection.continue_with", { provider: OPTION_TITLES[option] })}</span>
    </button>
  );
  return missingMetaMask ? <Tip text={t("connection.metamask_not_installed")}>{button}</Tip> : button();
}

function GridOption({ option, busy, metamask, onConnect }: OptionProps) {
  const missingMetaMask = option === "metamask" && !metamask;
  return (
    <Tip text={missingMetaMask ? t("connection.metamask_not_installed") : OPTION_TITLES[option]} names={!missingMetaMask}>
      {(ref) => (
        <button
          ref={ref}
          type="button"
          className={`${styles.button} ${styles.option}`}
          disabled={busy}
          aria-disabled={missingMetaMask || undefined}
          aria-label={OPTION_TITLES[option]}
          onClick={() => {
            if (!missingMetaMask) onConnect(option);
          }}
          data-testid={`more-${option}-button`}
        >
          <span className={styles.optionIcon} style={{ backgroundImage: `url("${ICONS[option] ?? ""}")` }} aria-hidden="true" />
        </button>
      )}
    </Tip>
  );
}

function EmailInput({ busy, error, onSubmit, onChange }: { busy: boolean; error: string | null; onSubmit: (email: string) => void; onChange: () => void }) {
  const [email, setEmail] = useState("");
  const valid = isEmailValid(email);
  const showInvalid = email.length > 0 && !valid;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (valid) onSubmit(email);
  };
  return (
    <form className={styles.email} onSubmit={submit} noValidate>
      <label className={styles.emailLabel} htmlFor="dcl-email-input">
        {t("email_input.recommended")}
      </label>
      <div className={styles.emailRow}>
        <input
          id="dcl-email-input"
          data-testid="email-input"
          className={styles.emailInput}
          type="email"
          placeholder={t("email_input.placeholder")}
          value={email}
          onChange={(e) => {
            setEmail(e.target.value);
            onChange();
          }}
          aria-invalid={showInvalid || !!error}
          disabled={busy}
          autoComplete="email"
        />
        <Button type="submit" size="lg" loading={busy} disabled={busy || !valid} data-testid="email-submit-button">
          {t("email_input.next")}
        </Button>
      </div>
      {showInvalid ? <p className={styles.emailError}>{t("email_input.validation_error")}</p> : null}
      {error && !showInvalid ? (
        <p className={styles.emailError} role="alert">
          {error}
        </p>
      ) : null}
    </form>
  );
}

type Modal = { state: ConnectionState; detail: string | null; pairing: PairingCode | null };
type Client = { userAgent: string; touch: number; injected: boolean; metamask: boolean; desktopShell: boolean };

export type LoginPageProps = {
  /** The query's `redirectTo`, as given; it is checked before any use. */
  redirectTo: string | null;
  /** The sign-in layout rollout's variant (`dapps-sign-in-primary-option`), null when off or unread. */
  layoutVariant: string | null;
  /** Magic's publishable key for the social options; null leaves them unavailable. */
  magicApiKey: string | null;
  /** A method the player already picked in the Explorer: started once the page knows its layout, if it offers it. */
  loginMethod?: ConnectionOption | null;
  walletSwitch?: boolean;
  /** A link for someone without an account yet: the title asks them to create one, until they say they have one. */
  newUser?: boolean;
  /** Valid invite referrer carried from `/invite/:referrer` or `/play?referrer=`. */
  referrer?: string | null;
  /**
   * The mobile app's sign-in (/auth/mobile): the page signs the player in as usual, with a session of `sessionMs`, then
   * hands it to `onSignedIn` instead of going on to the site. A signed-in visitor is not sent on, and a social sign-in
   * carries `mobile` through the provider so /auth/callback hands its session over the same way.
   */
  handoff?: LoginHandoff;
  /**
   * The sign-in relay (`/auth-api` or `AUTH_API_URL`), whose clock a new session's is checked against before going on.
   * Without it the check is skipped.
   */
  authApiUrl?: string | null;
};

export type LoginHandoff = {
  mobile: MobileSignIn;
  sessionMs: number;
  /** The mobile BFF's test accounts, or null where there are none. */
  testAuth: TestAuthConfig | null;
  /**
   * Called with the session and how it was made (null if the page didn't make it): the success is counted only once the
   * app has the session (MobileHandoff's `onHandedOff`).
   */
  onSignedIn: (identity: AuthIdentity, signedIn: { type: LoginType; method: ConnectionOption } | null) => void;
};

export default function LoginPage({
  redirectTo,
  layoutVariant,
  magicApiKey,
  loginMethod = null,
  walletSwitch = false,
  newUser = false,
  referrer = null,
  handoff,
  authApiUrl = null,
}: LoginPageProps) {
  const sessionMs = handoff?.sessionMs ?? SESSION_MS;
  const [isNewUser, setIsNewUser] = useState(newUser);
  const auth = useAuth();
  const tracker = useAuthTracker();
  // A session made: count the funnel's success. For the app's handoff the success waits until
  // the app has the session, and carries the method, as upstream's mobile flow does (MobileHandoff); on the website the
  // click carries the method.
  const handedOver = useRef<{ type: LoginType; method: ConnectionOption } | null>(null);
  const signedIn = useCallback(
    (identity: AuthIdentity, type: LoginType, method: ConnectionOption) => {
      if (handoff) handedOver.current = { type, method };
      else tracker.loginSuccess(identity.signer, type);
    },
    [tracker, handoff],
  );
  const [client, setClient] = useState<Client | null>(null);
  const [modal, setModal] = useState<Modal | null>(null);
  const [pending, setPending] = useState<{ option: ConnectionOption | null; walletRdns?: string } | null>(null);
  const [showMore, setShowMore] = useState(false);
  const [emailBusy, setEmailBusy] = useState(false);
  const [emailError, setEmailError] = useState<string | null>(null);
  const [otpEmail, setOtpEmail] = useState<string | null>(null);
  // Whether the code was sent by the mobile BFF for a test account, so it is answered there too.
  const [testAuthEmail, setTestAuthEmail] = useState(false);
  const walletConnect = useRef<AbortController | null>(null);
  // Each sign-in attempt's number; closing the modal or starting another makes an older attempt's answers stale.
  const attempt = useRef(0);

  // The phone's own option set and the browser's wallet are the browser's to report: they settle after hydration, so
  // the server's markup and the first client render agree.
  useEffect(() => {
    setClient({
      userAgent: navigator.userAgent,
      touch: navigator.maxTouchPoints ?? 0,
      injected: !!window.ethereum,
      metamask: hasMetaMask(),
      desktopShell: isDesktopShell(),
    });
  }, []);
  useEffect(() => () => {
    attempt.current++;
    walletConnect.current?.abort();
  }, []);
  useEffect(() => {
    if (referrer) storeReferrer(referrer);
  }, [referrer]);
  // A reader who is already signed in goes straight on, as upstream sends them.
  // The store is read directly: during hydration `useAuth` still reports the server's empty session.
  useEffect(() => {
    // The mobile app's sign-in wants a session of its own, whatever this browser holds.
    if (handoff) return;
    const identity = getIdentity();
    if (identity && !isIdentityExpired(identity)) {
      window.location.replace(safeRedirectTarget(redirectTo, new URL(window.location.href)));
    }
    // Only the session the page opens with counts: a sign-in made here navigates on its own.
  }, []);

  const layout = useMemo(
    () =>
      layoutOptions(
        optionSetFor(client?.userAgent ?? "", client?.touch ?? 0),
        signInOptionsMode(layoutVariant),
        client?.injected ?? false,
      ),
    [client, layoutVariant],
  );

  const target = useCallback(() => safeRedirectTarget(redirectTo, new URL(window.location.href)), [redirectTo]);
  const returnToSite = useCallback(() => window.location.assign(target()), [target]);
  const metamask = client?.metamask ?? false;
  // A session made, but the device's clock is off from the relay's: what would have happened next waits on the warning.
  const [clockWarning, setClockWarning] = useState<{ proceed: () => void } | null>(null);

  const goOn = useCallback(
    (identity: AuthIdentity | null) => {
      if (handoff) {
        // Every sign-in here makes a session of its own, so there is always one to hand over.
        if (!identity) {
          setModal({ state: "error-generic", detail: null, pairing: null });
          return;
        }
        setModal(null);
        handoff.onSignedIn(identity, handedOver.current);
        return;
      }
      setModal({ state: "redirecting", detail: null, pairing: null });
      const active = identity ?? getIdentity();
      const inviter = referrer ?? readStoredReferrer();
      if (inviter && active) void attributeInvitedSignIn(active, inviter).finally(returnToSite);
      else returnToSite();
    },
    [handoff, referrer, returnToSite],
  );

  // As upstream's sign-in does once a session is made: a clock the relay would disagree with is said before going on,
  // since every signed request after this would fail without a word. The check is best-effort (checkClockSync).
  const finish = useCallback(
    // `mine`: the attempt this sign-in belongs to, taken before whatever it awaited. A finish for one the reader has
    // since left (closed the wait, started another way in, left the page) does nothing.
    (identity: AuthIdentity | null, mine: number = attempt.current) => {
      if (attempt.current !== mine) return;
      if (!authApiUrl || !identity) {
        goOn(identity);
        return;
      }
      setModal({ state: "validating", detail: null, pairing: null });
      // Closing the wait, or starting another way in, moves the attempt on: this check's answer is then dropped.
      void checkClockSync(authApiUrl).then((inSync) => {
        if (attempt.current !== mine) return;
        // Only a clock the relay disagrees with is said; one it couldn't check for (null) goes on.
        if (inSync !== false) {
          goOn(identity);
          return;
        }
        setModal(null);
        setClockWarning({ proceed: () => goOn(identity) });
      });
    },
    [authApiUrl, goOn],
  );

  const connect = useCallback(
    async (option: ConnectionOption | null, walletRdns?: string) => {
      if (option === "email") {
        const input = document.getElementById("dcl-email-input");
        input?.scrollIntoView({ behavior: "smooth", block: "center" });
        input?.focus();
        return;
      }
      const mine = ++attempt.current;
      const live = () => attempt.current === mine;
      setPending({ option, walletRdns });
      if (option) tracker.loginClick(option, SOCIAL_OPTIONS.includes(option) ? "web2" : "web3");
      const method: ConnectionOption = option ?? "metamask";
      walletConnect.current?.abort();

      if (option && SOCIAL_OPTIONS.includes(option)) {
        if (!magicApiKey) {
          setModal({ state: "error-generic", detail: "Social sign-in is not configured on this site.", pairing: null });
          return;
        }
        setModal({ state: "redirecting", detail: null, pairing: null });
        try {
          const inviter = !handoff ? (referrer ?? readStoredReferrer()) : null;
          if (inviter) {
            await startMagicSignIn(magicApiKey, option, target(), null, inviter);
          } else {
            await startMagicSignIn(magicApiKey, option, target(), handoff?.mobile ?? null);
          }
        } catch (err) {
          tracker.loginError(err, "Social sign-in");
          if (live()) setModal({ state: "error-generic", detail: err instanceof Error ? err.message : null, pairing: null });
        }
        return;
      }

      const browserWallet = walletRdns ?? (option === "metamask" ? walletFor("metamask") ?? "injected" : option === "coinbase" ? walletFor("coinbase") : null);
      if (browserWallet) {
        let askedToSign = false;
        try {
          const signIn = async () => {
            if (!live()) return;
            // Never in a handoff: the app gets a session signed for it, not one this browser already holds.
            const active = !handoff && walletRdns && getIdentity();
            if (active && !isIdentityExpired(active) && browserWalletProvider(browserWallet)) {
              selectWallet(browserWallet);
              if ((await getConnectedAddress()) === active.signer) {
                if (live()) {
                  signedIn(active, "web3", method);
                  finish(active);
                }
                return;
              }
              if (!live()) return;
            }
            const identity = await signInWithBrowserWallet(browserWallet, sessionMs, (phase) => {
              askedToSign = phase === "signing";
              if (live()) setModal({ state: phase, detail: null, pairing: null });
            });
            if (!live()) return;
            setBrowserWalletIdentity(identity, browserWallet);
            rememberEmail(null);
            signedIn(identity, "web3", method);
            finish(identity);
          };
          // Tabs on this origin wait for the signing tab to publish its session before asking the wallet again.
          if (walletRdns && navigator.locks) {
            setModal({ state: "connecting", detail: null, pairing: null });
            await navigator.locks.request("dcl:browser-wallet-switch", signIn);
          } else {
            await signIn();
          }
        } catch (err) {
          const failure = failureState(err, askedToSign);
          tracker.loginError(err, "Browser wallet sign-in");
          if (live()) setModal({ ...failure, pairing: null });
        }
        return;
      }

      // WalletConnect, and Coinbase without its extension: a phone wallet pairs through the code.
      const request = new AbortController();
      walletConnect.current = request;
      setModal({ state: "connecting", detail: null, pairing: null });
      try {
        const session = await auth.connectWalletConnect({ signal: request.signal, expirationMs: sessionMs });
        if (request.signal.aborted) {
          session.cancel();
          return;
        }
        request.signal.addEventListener("abort", session.cancel, { once: true });
        setModal({ state: "connecting", detail: null, pairing: { qrDataUrl: session.qrDataUrl, uri: session.uri } });
        const identity = await session.connected;
        if (request.signal.aborted) return;
        if (identity) {
          rememberEmail(null);
          signedIn(identity, "web3", method);
          finish(identity);
        } else setModal({ state: "error-connection-failed", detail: null, pairing: null });
      } catch (err) {
        if (!request.signal.aborted) {
          const failure = failureState(err, false);
          tracker.loginError(err, "WalletConnect sign-in");
          setModal({ ...failure, pairing: null });
        }
      }
    },
    [auth, finish, handoff, magicApiKey, referrer, sessionMs, signedIn, target, tracker],
  );

  // The method picked in the Explorer, started once, as its button would; one the layout doesn't offer, or
  // one that fails or is closed, leaves the page's own options.
  const requested = useRef(false);
  useEffect(() => {
    if (requested.current || client == null || client.desktopShell) return;
    requested.current = true;
    const signer = walletSwitch ? getSuspendedWalletSigner() : null;
    const walletRdns = signer && browserWalletRdnsFor(signer);
    if (typeof walletRdns === "string") void connect(null, walletRdns);
    else if (loginMethod && loginMethod !== "email" && layoutOffers(layout, loginMethod)) void connect(loginMethod);
  }, [client, layout, loginMethod, walletSwitch, connect]);

  const closeModal = useCallback(() => {
    attempt.current++;
    walletConnect.current?.abort();
    walletConnect.current = null;
    setModal(null);
    setPending(null);
  }, []);

  const sendCode = useCallback(
    async (email: string) => {
      setEmailBusy(true);
      setEmailError(null);
      tracker.loginClick("email", "web2");
      try {
        // A test account of the mobile app gets its code from the mobile BFF, unless the BFF refuses the address.
        const viaTestAuth =
          !!handoff?.testAuth && isTestAuthEmail(email, handoff.testAuth) && (await sendTestAuthCode(email, handoff.testAuth));
        if (!viaTestAuth) await auth.startEmailSignIn(email);
        setTestAuthEmail(viaTestAuth);
        setOtpEmail(email);
      } catch (err) {
        const message = err instanceof Error ? err.message : "";
        if (message === "Failed to fetch" || message.toLowerCase().includes("network")) setEmailError(t("login.errors.network_error"));
        else if (message.toLowerCase().includes("invalid email")) setEmailError(t("login.errors.invalid_email"));
        else setEmailError(message || t("login.errors.failed_send_code"));
      } finally {
        setEmailBusy(false);
      }
    },
    [auth, handoff, tracker],
  );

  const verifyCode = useCallback(
    async (code: string) => {
      if (!otpEmail) return;
      // Taken before the verification: a page left meanwhile does nothing with its answer.
      const mine = attempt.current;
      if (testAuthEmail && handoff?.testAuth) {
        // The BFF answers the code with the test account's identity, signed on its side; nothing is kept here.
        const identity = await verifyTestAuthCode(otpEmail, code, handoff.testAuth);
        if (attempt.current !== mine) return;
        tracker.otpVerified();
        signedIn(identity, "web2", "email");
        setOtpEmail(null);
        finish(identity, mine);
        return;
      }
      // The failure itself reaches the modal, which words a network drop or a refused code apart.
      let identity: AuthIdentity | null;
      try {
        identity = await auth.verifyEmailSignIn(otpEmail, code, { expirationMs: sessionMs, rethrow: true });
        if (attempt.current !== mine) return;
        if (!identity) throw new Error(t("email_login_modal.invalid_or_expired"));
      } catch (err) {
        tracker.otpFailed(err);
        throw err;
      }
      tracker.otpVerified();
      signedIn(identity, "web2", "email");
      rememberEmail(otpEmail);
      setOtpEmail(null);
      finish(identity, mine);
    },
    [auth, finish, handoff, otpEmail, sessionMs, signedIn, testAuthEmail, tracker],
  );

  const resendCode = useCallback(async () => {
    if (!otpEmail) return;
    // A test account's code comes from the BFF, which is also what checks it.
    if (testAuthEmail && handoff?.testAuth) {
      if (!(await sendTestAuthCode(otpEmail, handoff.testAuth))) throw new Error(t("email_login_modal.failed_resend"));
      return;
    }
    await auth.startEmailSignIn(otpEmail);
  }, [auth, handoff, otpEmail, testAuthEmail]);

  const busy = pending !== null && modal !== null;

  return (
    <main className={styles.main} data-testid="login-page">
      <Backdrop />
      <div className={styles.left}>
        <div className={styles.leftInfo}>
          <div className={styles.mainContainer}>
            <div className={styles.connection}>
              <div className={styles.logoRow}>
                <img className={styles.logo} src={logo} alt="Decentraland" width={48} height={48} />
              </div>
              <div className={styles.content}>
                <h1 className={styles.title}>{t(isNewUser ? "connection.title_new_user" : "connection.title")}</h1>
                {client?.desktopShell ? (
                  <DesktopLogin beginSignIn={beginShellBrowserSignIn} onSignedIn={() => goOn(getIdentity())} />
                ) : (
                  <>
                    <EmailInput busy={emailBusy} error={emailError} onSubmit={(email) => void sendCode(email)} onChange={() => setEmailError(null)} />
                    {layout.first || layout.second ? <div className={styles.divider}>{t("connection.or_continue_with")}</div> : null}
                    <div className={styles.primaryList}>
                      {layout.first ? <PrimaryOption option={layout.first} busy={busy} metamask={metamask} onConnect={(o) => void connect(o)} /> : null}
                      {layout.second ? <PrimaryOption option={layout.second} busy={busy} metamask={metamask} onConnect={(o) => void connect(o)} /> : null}
                    </div>
                  </>
                )}
              </div>
              {!client?.desktopShell && layout.more.length > 0 ? (
                <div className={styles.more}>
                  <button type="button" className={styles.moreButton} aria-expanded={showMore} onClick={() => setShowMore((v) => !v)} data-testid="show-more-button">
                    {t("connection.more_options")}
                    <svg viewBox="0 0 24 24" aria-hidden="true">
                      <path d={showMore ? "m12 8-6 6 1.41 1.41L12 10.83l4.59 4.58L18 14z" : "M16.59 8.59 12 13.17 7.41 8.59 6 10l6 6 6-6z"} />
                    </svg>
                  </button>
                  {showMore ? (
                    <div className={styles.grid} data-testid="more-options">
                      {layout.more.map((option) => (
                        <GridOption key={option} option={option} busy={busy} metamask={metamask} onConnect={(o) => void connect(o)} />
                      ))}
                    </div>
                  ) : null}
                </div>
              ) : null}
            </div>
            {isNewUser ? (
              <p className={styles.newUserInfo}>
                {t("login.already_have_account")}{" "}
                <button type="button" onClick={() => setIsNewUser(false)}>
                  {t("login.sign_in")}
                </button>
              </p>
            ) : null}
          </div>
        </div>
      </div>
      {clockWarning ? (
        <ClockSyncModal
          continueLabel={t(handoff ? "clock_sync_modal.continue" : "clock_sync_modal.continue_to_site")}
          onContinue={() => {
            const { proceed } = clockWarning;
            setClockWarning(null);
            proceed();
          }}
          onClose={() => setClockWarning(null)}
        />
      ) : null}
      {modal ? (
        <ConnectionModal
          state={modal.state}
          detail={modal.detail}
          pairing={modal.pairing}
          onClose={closeModal}
          onTryAgain={() => {
            const retry = pending;
            closeModal();
            if (retry) void connect(retry.option, retry.walletRdns);
          }}
        />
      ) : null}
      {otpEmail ? (
        <EmailLoginModal
          email={otpEmail}
          verify={verifyCode}
          resend={async () => {
            // Counted once a new code is on its way, as upstream does: a refused resend sends none.
            await resendCode();
            tracker.otpResent();
          }}
          onBack={() => setOtpEmail(null)}
          onClose={() => setOtpEmail(null)}
        />
      ) : null}
    </main>
  );
}
