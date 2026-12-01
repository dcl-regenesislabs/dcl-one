// The approval page's views: the generic review of a request (ApprovalCard, and what it shows of the payload), the
// phone wallet's pairing panel, the deep-link sign-in, and the terminal states with their one action. They draw what
// the route decides (auth.requests.$id.tsx) and decide nothing themselves.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Button } from "@dcl/one-ui";

import { formatUntrustedLabel } from "@/data/lib/auth/untrusted-label";

import { launchDeepLink } from "./auth-deeplink";
import { acknowledgmentBlocked, gatesOnPayloadReading, isScrolledToEnd } from "./auth-message-scroll";
import type { RelayedFact } from "./auth-relay-facts";
import {
  approveBlocked,
  decodeSignatureMessage,
  isOpaqueSignatureMessage,
  previewTransaction,
  type UnverifiableReason,
} from "./auth-request-params";
import actions from "./auth-request-actions.module.css";
import { Acknowledgment, ApprovalFooter, CodeAcknowledgment, VerificationCode } from "./auth-request-parts";
import type { ReadyRequest } from "./auth-request-recovery";
import { MALICIOUS_REQUEST_TITLE, requestWarnings } from "./auth-request-warnings";
import styles from "./auth-request.module.css";
import {
  escapeUnreadableTypedDataText,
  MAX_DISPLAYED_TYPED_DATA_CHARS,
  sanitizeTypedDataForDisplay,
  truncateForDisplay,
} from "./auth-typed-data-escape";

const useIsomorphicLayoutEffect = typeof document === "undefined" ? useEffect : useLayoutEffect;

const UNVERIFIABLE_NOTICE: Record<UnverifiableReason, string> = {
  opaque_message:
    "This message doesn't look like readable text, so you can't check what you're signing. It could be a hash that authorizes an action in a contract. Only sign it if you trust the app that requested it.",
  unverified_message:
    "Reading this message says nothing about what the signature is then used for. It could log you in to another site or app as you, or authorize an off-chain order, listing or spending permission over your assets. Only sign it if you trust the app that requested it.",
  unrecognized_typed_data:
    "This page can't preview what this signature authorizes. Only sign it if you trust the app that requested it.",
  unsimulated_transaction:
    "This page can't preview what this transaction will do with your assets. Only send it if you trust the app that requested it.",
};

// The payload as the card would show it whole; `shown` then cuts it to what the page can display.
function typedDataText(value: unknown): string {
  if (typeof value === "string") {
    try {
      return JSON.stringify(sanitizeTypedDataForDisplay(JSON.parse(value)), null, 2);
    } catch {
      return escapeUnreadableTypedDataText(value);
    }
  }
  return JSON.stringify(sanitizeTypedDataForDisplay(value), null, 2);
}

function messageParamsText(params: unknown[]): string {
  return JSON.stringify(sanitizeTypedDataForDisplay(params), null, 2);
}

const MAX_LISTED_DROPPED_FIELDS = 3;

function droppedFieldsText(dropped: string[]): string {
  const listed = dropped
    .slice(0, MAX_LISTED_DROPPED_FIELDS)
    .map((name) => formatUntrustedLabel(name));
  const rest = dropped.length - listed.length;
  return `Not sent to the wallet: ${listed.join(", ")}${rest > 0 ? ` and ${rest} more` : ""}`;
}

/**
 * What the card shows of a request. `truncated`: the page cut the detail or the note short, measured on the whole text
 * before cutting (never read back from what is shown, which a message could imitate).
 */
type RequestSummary = { title: string; detail: string; note?: string; truncated: boolean };

export function describeRequest(request: ReadyRequest): RequestSummary {
  let truncated = false;
  const shown = (text: string): string => {
    if (text.length > MAX_DISPLAYED_TYPED_DATA_CHARS) truncated = true;
    return truncateForDisplay(text);
  };
  switch (request.method) {
    case "personal_sign": {
      const message = decodeSignatureMessage(request.params[0]);
      const detail =
        message === null
          ? shown(messageParamsText(request.params))
          : shown(isOpaqueSignatureMessage(message) ? escapeUnreadableTypedDataText(message) : message);
      return { title: "Sign a message", detail, truncated };
    }
    case "eth_signTypedData_v3":
    case "eth_signTypedData_v4": {
      const detail = shown(typedDataText(request.params[1]));
      return { title: "Sign typed data", detail, truncated };
    }
    case "eth_sendTransaction": {
      const { shown: fields, dropped } = previewTransaction(request.params);
      const note = dropped.length > 0 ? shown(droppedFieldsText(dropped)) : undefined;
      return { title: "Send a transaction", detail: JSON.stringify(fields, null, 2), note, truncated };
    }
  }
}

/**
 * Whether the card could not show the whole request: an account the page signs for has no wallet window to show the
 * rest, so it can't approve what the card cut short.
 */
export function previewIncomplete(request: ReadyRequest): boolean {
  return describeRequest(request).truncated;
}

export const TOO_LARGE_FOR_PAGE =
  "This request is too large to show here in full, so this account can't approve it from this page.";

export function formatCountdown(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

/**
 * A phone wallet's approval in progress: the pairing code until it pairs, then Cancel until it answers (a wallet that
 * never shows the prompt can't hold the reader).
 */
export function WalletConnectPanel({
  pairing,
  waiting,
  onCancel,
}: {
  pairing: { qrDataUrl: string; uri: string } | null;
  waiting: boolean;
  onCancel?: () => void;
}) {
  if (pairing) {
    // Part of the page, not a modal: it takes no focus, so it is a labelled region rather than a dialog.
    return (
      <div className={actions.panel} role="region" aria-label="Pair your phone wallet">
        <p className={actions.hint}>Scan this code with your phone wallet, then approve the request there.</p>
        <img src={pairing.qrDataUrl} alt="WalletConnect pairing code" width={220} height={220} className={actions.qr} />
        <a href={pairing.uri} className={actions.walletLink}>
          Open in your wallet app
        </a>
        <Button variant="outline" size="md" onClick={onCancel}>
          Cancel WalletConnect
        </Button>
      </div>
    );
  }
  // The status stays mounted, empty until the phone has the request, so screen readers announce the hint when it comes.
  return (
    <div className={waiting ? actions.panel : undefined}>
      <p className={actions.status} role="status">
        {waiting ? "Approve the request in your phone wallet. If it doesn\u2019t show it, cancel and try again." : null}
      </p>
      {waiting ? (
        <Button variant="outline" size="md" onClick={onCancel}>
          Cancel WalletConnect
        </Button>
      ) : null}
    </div>
  );
}

type ApprovalCardProps = {
  host: string;
  request: ReadyRequest;
  remaining: number | null;
  mustValidate: boolean;
  acknowledged: boolean;
  onAcknowledged: (checked: boolean) => void;
  unverifiable: UnverifiableReason | null;
  effectsAcknowledged: boolean;
  onEffectsAcknowledged: (checked: boolean) => void;
  error: string | null;
  isSigning: boolean;
  walletDetected: boolean;
  /** The page signs for this account (an email or social sign-in), so there is no wallet window to wait for. */
  signsInPage?: boolean;
  /** A phone wallet approves through WalletConnect: Approve shows a pairing code first. */
  viaWalletConnect?: boolean;
  /** The pairing code while it waits for the phone wallet. */
  pairing?: { qrDataUrl: string; uri: string } | null;
  /** The phone wallet paired and has the request: Cancel stays until it answers. */
  walletConnectWaiting?: boolean;
  onCancelPairing?: () => void;
  /** The transaction is relayed through Decentraland (auth-request-route.ts): what the decoded call does. */
  relayed?: RelayedFact[] | null;
  onApprove: () => void;
  onDeny: () => void;
};

export function ApprovalCard({
  host,
  request,
  remaining,
  mustValidate,
  acknowledged,
  onAcknowledged,
  unverifiable,
  effectsAcknowledged,
  onEffectsAcknowledged,
  error,
  isSigning,
  walletDetected,
  signsInPage = false,
  viaWalletConnect = false,
  pairing = null,
  walletConnectWaiting = false,
  onCancelPairing,
  relayed = null,
  onApprove,
  onDeny,
}: ApprovalCardProps) {
  const summary = useMemo(() => describeRequest(request), [request]);
  const tooLargeForPage = signsInPage && summary.truncated;
  const isTransaction = request.method === "eth_sendTransaction";
  const blocked = approveBlocked({
    isSigning,
    mustValidate,
    acknowledged,
    unverifiable,
    effectsAcknowledged,
  });

  const gatesOnReading = gatesOnPayloadReading(unverifiable);
  const detailRef = useRef<HTMLPreElement>(null);
  const [readToEnd, setReadToEnd] = useState(true);
  const measureDetail = useCallback(() => {
    const element = detailRef.current;
    if (element && isScrolledToEnd(element)) setReadToEnd(true);
  }, []);
  useIsomorphicLayoutEffect(() => {
    if (!gatesOnReading) return;
    if (detailRef.current) detailRef.current.scrollTop = 0;
    setReadToEnd(false);
    measureDetail();
    window.addEventListener("resize", measureDetail);
    return () => window.removeEventListener("resize", measureDetail);
  }, [gatesOnReading, measureDetail, summary.detail]);
  const ackBlocked = acknowledgmentBlocked(gatesOnReading, readToEnd);

  return (
    <div className={styles.card}>
      <h2 className={styles.title}>Approve this request</h2>
      <p className={styles.text}>
        The app on your device is asking your wallet to approve the action below on{" "}
        <strong>{host}</strong>.
      </p>

      <VerificationCode code={request.code} />

      <p id="auth-payload-label" className={`${styles.text} ${styles.payloadLabel}`}>
        {summary.title}
      </p>
      {isTransaction ? null : (
        <p className={`${styles.text} ${styles.small} ${styles.method}`}>
          Wallet method <span className={styles.chip}>{request.method}</span>
        </p>
      )}
      <pre
        className={styles.detail}
        ref={detailRef}
        onScroll={measureDetail}
        role="region"
        aria-labelledby="auth-payload-label"
        tabIndex={0}
      >
        {summary.detail}
      </pre>
      {summary.note ? (
        <p className={`${styles.text} ${styles.small} ${styles.detailNote}`}>
          {summary.note}
        </p>
      ) : null}
      {relayed ? (
        <div role="note" aria-label="What this call does" className={styles.relayed}>
          <dl className={`${styles.facts} ${styles.factsRelayed}`} data-testid="relayed-facts">
            {relayed.map((fact) => (
              <div key={fact.label} className={`${styles.fact} ${styles.factRelayed}`}>
                <dt className={`${styles.factLabel} ${styles.factLabelRelayed}`}>{fact.label}</dt>
                <dd className={styles.factValue}>{fact.value}</dd>
              </div>
            ))}
          </dl>
          <p className={`${styles.text} ${styles.small} ${styles.relayedNote}`}>
            Decentraland sends it and pays the network fee: you sign a message, not a transaction.
          </p>
        </div>
      ) : null}

      {request.sender ? (
        <p className={`${styles.text} ${styles.small}`}>
          For account <span className={styles.chip}>{shorten(request.sender)}</span>
        </p>
      ) : null}

      {remaining !== null ? (
        <p className={`${styles.text} ${styles.small}`}>Expires in {formatCountdown(remaining)}</p>
      ) : null}

      {mustValidate ? <CodeAcknowledgment checked={acknowledged} onChange={onAcknowledged} /> : null}

      {unverifiable !== null ? (
        <>
          <p className={`${styles.text} ${styles.body} ${styles.notice}`} role="note">
            {UNVERIFIABLE_NOTICE[unverifiable]}
          </p>
          {ackBlocked ? (
            <p className={`${styles.text} ${styles.small} ${styles.readHint}`}>
              Scroll to the end of the content before continuing.
            </p>
          ) : null}
          <div className={styles.warning} role="alert">
            <p className={styles.warningTitle}>{MALICIOUS_REQUEST_TITLE}</p>
            <ul className={styles.warningList}>
              {requestWarnings(request.method).map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          </div>
          <Acknowledgment
            label="I have read everything above and I take full responsibility for what this action does with my wallet, including any loss of assets."
            checked={effectsAcknowledged}
            disabled={ackBlocked}
            onChange={onEffectsAcknowledged}
          />
        </>
      ) : null}

      {error ? (
        <p className={`${styles.text} ${styles.error}`} role="alert">
          {error}
        </p>
      ) : null}

      {tooLargeForPage ? (
        <p className={`${styles.text} ${styles.error}`} role="note">
          {TOO_LARGE_FOR_PAGE}
        </p>
      ) : null}

      <WalletConnectPanel pairing={pairing} waiting={walletConnectWaiting} onCancel={onCancelPairing} />

      <button className={styles.primary} onClick={onApprove} disabled={blocked || ackBlocked || tooLargeForPage}>
        {signsInPage
          ? isSigning
            ? "Signing\u{2026}"
            : "Approve"
          : isSigning
            ? "Waiting for your wallet\u{2026}"
            : viaWalletConnect
              ? "Approve with WalletConnect"
              : "Approve in wallet"}
      </button>
      <button className={styles.secondary} onClick={onDeny} disabled={isSigning}>
        Deny
      </button>

      {!walletDetected && !signsInPage && !viaWalletConnect ? (
        <p className={`${styles.text} ${styles.small} ${styles.spaced}`}>
          No wallet detected in this browser. Approving will prompt you to connect one.
        </p>
      ) : null}

      <ApprovalFooter />
    </div>
  );
}

/** A submission another tab still holds: looked at again on request, with nothing signed, sent or told meanwhile. */
export function CheckAgain({ onCheck }: { onCheck: () => void }) {
  return (
    <div className={actions.action}>
      <Button size="md" onClick={onCheck}>
        Check again
      </Button>
    </div>
  );
}

/** An outcome the app hasn't been told yet: delivered again on request, with nothing signed or sent again. */
export function DeliveryRetry({ onRetry }: { onRetry: () => void }) {
  return (
    <div className={actions.action}>
      <p className={actions.hint}>The app that asked for this hasn&#x2019;t been told yet.</p>
      <Button size="md" onClick={onRetry}>
        Tell the app again
      </Button>
    </div>
  );
}

export function Terminal({
  title,
  children,
  action,
}: {
  title: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className={styles.card}>
      <h2>{title}</h2>
      <p className={styles.text}>{children}</p>
      {action}
    </div>
  );
}

/** A terminal state's one action. */
export function TerminalAction({ onClick, children }: { onClick: () => void; children: string }) {
  return (
    <div className={styles.actions}>
      <Button size="lg" onClick={onClick}>
        {children}
      </Button>
    </div>
  );
}

type DeepLinkContinueCardProps = {
  appName: string;
  host: string;
  account: string;
  /** The session ends within a day: it is not handed over, and the visitor signs in again instead. */
  renew: boolean;
  /** The app's method, named, when the session was signed in another way. */
  requestedMethod: string | null;
  isSigningIn: boolean;
  error: string | null;
  onContinue: () => void;
  /** Signs out, then the sign-in page (with the app's method, if any), which comes back here. */
  onSignInAgain: () => void;
};

/**
 * A deep-link sign-in in a browser that is already signed in. The visitor hands that account to the app, or signs out
 * and signs in again: with another account, with the method the app asked for, or for a fresh session when this one is
 * about to end. The page is opened by a link, so nothing is handed over or signed out without a click here.
 */
export function DeepLinkContinueCard({
  appName,
  host,
  account,
  renew,
  requestedMethod,
  isSigningIn,
  error,
  onContinue,
  onSignInAgain,
}: DeepLinkContinueCardProps) {
  return (
    <div className={styles.card}>
      <h2 className={styles.title}>{`Sign in to ${appName}`}</h2>
      <p className={styles.text}>
        {`${appName} on this device is waiting for you to sign in. You're signed in on `}
        <strong>{host}</strong> as:
        <br />
        <span className={`${styles.chip} ${styles.chipWrap}`}>{account}</span>
      </p>
      {renew ? (
        <p className={`${styles.text} ${styles.body}`}>
          This session ends in less than a day, so it can&#x2019;t be handed to the app. Sign in again to start a fresh
          one.
        </p>
      ) : (
        <>
          {requestedMethod ? (
            <p className={`${styles.text} ${styles.body}`}>{`${appName} asked you to sign in with ${requestedMethod}.`}</p>
          ) : null}
          <p className={`${styles.text} ${styles.body}`}>
            {`Continue only if you started this sign-in in ${appName}: it signs the app in with this account, sharing this browser's session. It costs nothing and moves no funds.`}
          </p>
        </>
      )}

      {error ? (
        <p className={`${styles.text} ${styles.error}`} role="alert">
          {error}
        </p>
      ) : null}

      {renew ? (
        <button className={styles.primary} onClick={onSignInAgain} disabled={isSigningIn}>
          Sign in again
        </button>
      ) : (
        <>
          <button className={styles.primary} onClick={onContinue} disabled={isSigningIn}>
            {isSigningIn ? "Signing you in\u{2026}" : "Continue"}
          </button>
          <button className={styles.secondary} onClick={onSignInAgain} disabled={isSigningIn}>
            {requestedMethod ? `Sign in with ${requestedMethod}` : "Use another account"}
          </button>
        </>
      )}

      <p className={styles.footer}>This page signs you in to a Decentraland app on this device.</p>
    </div>
  );
}

const CONTINUE_COUNTDOWN_SECONDS = 5;

// Sign-in has already succeeded here, so a launch the page can't confirm is never reported as a
// failure: the browser's "Open the app?" prompt keeps the page in focus, which looks the same
// as a launch that didn't happen.
export function ContinueInApp({ appName, deepLinkUrl }: { appName: string; deepLinkUrl: string }) {
  const [countdown, setCountdown] = useState(CONTINUE_COUNTDOWN_SECONDS);
  const [hasAttempted, setHasAttempted] = useState(false);
  const [hasLaunched, setHasLaunched] = useState(false);
  const [launchUnconfirmed, setLaunchUnconfirmed] = useState(false);
  const isLaunchingRef = useRef(false);

  const attemptDeepLink = useCallback(async () => {
    if (isLaunchingRef.current) return;
    isLaunchingRef.current = true;
    setHasAttempted(true);
    setLaunchUnconfirmed(false);
    try {
      const wasLaunched = await launchDeepLink(deepLinkUrl);
      setHasLaunched(wasLaunched);
      setLaunchUnconfirmed(!wasLaunched);
    } finally {
      isLaunchingRef.current = false;
    }
  }, [deepLinkUrl]);

  useEffect(() => {
    if (hasAttempted) return;
    const interval = setInterval(() => {
      setCountdown((prev) => (prev <= 0 ? 0 : prev - 1));
    }, 1000);
    return () => clearInterval(interval);
  }, [hasAttempted]);

  useEffect(() => {
    if (hasAttempted) return;
    if (countdown === 0) void attemptDeepLink();
  }, [attemptDeepLink, countdown, hasAttempted]);

  let status: string;
  if (hasLaunched) {
    status = `Opening ${appName}\u{2026} You can close this tab once the app opens.`;
  } else if (launchUnconfirmed) {
    status =
      `If your browser asks to open ${appName}, allow it. ` +
      `If nothing happens, make sure ${appName} is installed and try again.`;
  } else if (hasAttempted) {
    status = `Opening ${appName}\u{2026}`;
  } else {
    status = `Returning you to ${appName} in ${countdown}\u{2026}`;
  }

  return (
    <div className={styles.card}>
      <h2>Sign-in successful</h2>
      <p className={styles.text}>{status}</p>
      <div className={styles.actions}>
        <Button size="lg" onClick={() => void attemptDeepLink()}>
          {`Return to ${appName}`}
        </Button>
      </div>
      {launchUnconfirmed ? (
        <p className={styles.footer}>
          <a href={deepLinkUrl} className={styles.footerLink}>
            Open the link directly
          </a>
        </p>
      ) : null}
    </div>
  );
}

export function shorten(address: string): string {
  if (!address) return address;
  const cut =
    address.length < 12
      ? address
      : `${address.slice(0, 6)}\u{2026}${address.slice(-4)}`;
  return escapeUnreadableTypedDataText(cut);
}
