import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { Button } from "@dcl/one-ui";
import { data, useLoaderData } from "react-router";

import { useAuth } from "@/data/lib/auth/context";
import { isIdentityExpired } from "@/data/lib/auth/expiry";
import { getIdentity } from "@/data/lib/auth/session";
import { magicApiKey } from "@/data/lib/auth/magic-config";
import { hasMagicSession, magicClient } from "@/data/lib/auth/magic-session";
import { signInKindFor } from "@/data/lib/auth/signin-kind";
import { getThirdwebSession, makeInAppSigner } from "@/data/lib/auth/thirdweb";
import { formatUntrustedLabel } from "@/data/lib/auth/untrusted-label";
import { MetaTransactionError } from "@/data/lib/creators/chain/metaTransaction";
import {
  connectWallet,
  getConnectedAddress,
  hasWallet,
  selectWallet,
  walletProvider,
  WalletError,
  type Eip1193Provider,
} from "@/data/lib/auth/wallet";

import {
  AUTH_API_TIMEOUT_MS,
  authApiClient,
  handoffWithDeadline,
  withDeadline,
} from "../lib/auth-api-client";
import {
  deepLinkLoginPath,
  deepLinkSessionStep,
  getAuthRequestId,
  getDeepLinkTarget,
  getSigninDeeplink,
  handOffIdentity,
  identityBindingFor,
  isBridgeOnlyEnabled,
  isDeepLinkFlowEnabled,
  isSameHandoff,
  isValidUuidV4,
  launchDeepLink,
  resolveAuthApiUrl,
  startsRequestRecovery,
  type DeepLinkSessionStep,
  type DeepLinkTarget,
} from "../lib/auth-deeplink";
import { isFramed, NO_FRAMES } from "../lib/auth-framing";
import { OPTION_TITLES, requestedOption } from "@/features/auth/login/options";
import {
  acknowledgmentBlocked,
  gatesOnPayloadReading,
  isScrolledToEnd,
} from "../lib/auth-message-scroll";
import { runExclusive } from "../lib/auth-reentrancy";
import { hasWalletConnect, pairWalletConnectForApproval } from "@/data/lib/auth/walletconnect";
import {
  pairsPhoneWallet,
  PhoneWalletDidNotSign,
  SignedByAnotherAccount,
  walletConnectVerifiable,
  WALLETCONNECT_METHODS,
  walletConnectChainFor,
  walletConnectRequestProvider,
  approvalSignerFor,
  failureCode,
  inAppRequestProvider,
  magicRequestProvider,
  UNSUPPORTED_METHOD,
  type ApprovalSigner,
  type SessionFacts,
  type SignGuard,
} from "../lib/auth-request-signer";
import {
  RPC_USER_REJECTED,
  approveBlocked,
  buildWalletRequest,
  decodeSignatureMessage,
  denialSender,
  isOpaqueSignatureMessage,
  isSameAccount,
  previewTransaction,
  rejectionOutcome,
  type RejectionKind,
  type RequestRejection,
  type UnverifiableReason,
} from "../lib/auth-request-params";
import {
  isRequestExpired,
  recoverAuthRequest,
  type LoadResult,
  type ReadyRequest,
} from "../lib/auth-request-recovery";
import { MALICIOUS_REQUEST_TITLE, requestWarnings } from "../lib/auth-request-warnings";
import {
  ackRow,
  brandFooter,
  button,
  card,
  chip,
  codeBox,
  codeDigits,
  codeLabel,
  denyButton,
  detailBox,
  subtle,
  warningBox,
  warningList,
  warningTitle,
} from "../lib/auth-request-styles";
import { isDecentralandCollection, relayChainFor, trustedRpc } from "../lib/auth-relay-contracts";
import { RELAY_POST_DEADLINE_MS, relayReviewedCall } from "../lib/auth-request-relay";
import { ownSubmission, submissionOwner, type OwnerView, type SubmissionOwner } from "../lib/auth-relayed-owner";
import {
  asSettled,
  awaitRelayedSubmission,
  canAnswerRelayedRequests,
  claimRelayedAnswer,
  claimRelayedSubmission,
  markRelayedSubmissionDelivered,
  readRelayedSubmission,
  type Ending,
  type SettledSubmission,
  type Settlement,
  type SubmissionClaim,
  type SubmissionOutcome,
} from "../lib/auth-relayed-submissions";
import { routeTransaction, type TransactionRoute } from "../lib/auth-request-route";
import actions from "../lib/auth-request-actions.module.css";
import { relayedFacts, type RelayedFact } from "../lib/auth-relay-facts";
import { notifyTip } from "../lib/auth-tip-forward";
import { fetchCreatorPlace, fetchTokenMetadata, transferReview, type TransferReview } from "../lib/auth-transfer";
import { TransferConfirmCard, TransferOutcome } from "../lib/auth-transfer-views";
import { creditsReview, fetchCollectionItem, type CreditsReview } from "../lib/auth-credits-review";
import { fetchAuthorizedCharge, readManaUsdRate } from "../lib/auth-credits-pricing";
import { checkCreditsMetaTransaction } from "../lib/auth-credits-purchase";
import { CreditsPurchaseCard, CreditsPurchaseOutcome, type SignatureDelivery } from "../lib/auth-credits-views";
import {
  escapeUnreadableTypedDataText,
  sanitizeTypedDataForDisplay,
  MAX_DISPLAYED_TYPED_DATA_CHARS,
  truncateForDisplay,
} from "../lib/auth-typed-data-escape";

import type { Route } from "./+types/auth.requests.$id";

export function meta(_args: Route.MetaArgs) {
  return [{ title: "Approve sign-in request \u{2014} Decentraland" }];
}

export function headers(): Record<string, string> {
  return { "Cache-Control": "no-store", ...NO_FRAMES };
}

const ID_RE = /^[0-9a-fA-F-]{30,80}$/;
const NO_STORE = { headers: { "cache-control": "no-store" } };

const useIsomorphicLayoutEffect = typeof document === "undefined" ? useEffect : useLayoutEffect;

type LoadedRequest = {
  id: string;
  valid: boolean;
  host: string;
  loginMethod: string;
  isDeepLink: boolean;
  deepLinkIdValid: boolean;
  bridgeOnly: boolean;
  authRequestId: string | null;
  authApiUrl: string;
  target: DeepLinkTarget;
};

export async function loader({ request, params }: Route.LoaderArgs) {
  const url = new URL(request.url);
  const id = params.id ?? "";
  const loaded: LoadedRequest = {
    id,
    valid: ID_RE.test(id),
    host: url.host,
    loginMethod: url.searchParams.get("loginMethod") ?? "",
    isDeepLink: isDeepLinkFlowEnabled(url.searchParams),
    deepLinkIdValid: isValidUuidV4(id),
    bridgeOnly: isBridgeOnlyEnabled(url.searchParams),
    authRequestId: getAuthRequestId(url.searchParams),
    authApiUrl: resolveAuthApiUrl(process.env.AUTH_API_URL, url.host),
    target: getDeepLinkTarget(url.searchParams),
  };
  return data(loaded, NO_STORE);
}

const INVALID_DEEP_LINK_ID_MESSAGE = "The sign-in link is invalid.";
const SIGN_OUT_FAILED_MESSAGE =
  "This browser couldn't sign out of its current account. Sign out, then start the sign-in again from the app.";

// What a phone wallet can't approve from here. Nothing is told for it: the request stays open, to be approved from a
// device whose browser has a wallet.
const WALLETCONNECT_TRANSACTION =
  "A wallet paired through WalletConnect can sign a message here, but can't send this transaction from here. The request is still open: approve it from a device with a wallet in its browser.";
const WALLETCONNECT_CHAIN =
  "A wallet paired through WalletConnect can't sign for this request's network from here. The request is still open: approve it from a device with a wallet in its browser.";
// Typed data whose signature this page couldn't check against the request's account (walletConnectVerifiable).
const WALLETCONNECT_UNVERIFIABLE =
  "A wallet paired through WalletConnect can't approve this request from here: this page can't check what its signature would cover. The request is still open: approve it from a device with a wallet in its browser.";
// What the phone answered instead of a signature: nothing was sent, and nothing is told, since anyone who scans the code
// can pair as the request's account.
const PHONE_DECLINED =
  "Your phone wallet declined it, so nothing was signed or sent. The request is still open: approve it again, or deny it here.";
const PHONE_DID_NOT_SIGN =
  "Your phone wallet didn't sign it, so nothing was sent. The request is still open: approve it again, or deny it here.";
// A phone wallet that didn't pair, whatever it answered: nothing was signed or told.
const WALLETCONNECT_NOT_PAIRED =
  "Your phone wallet didn't pair, so nothing was signed or sent. The request is still open: approve it again to show a new code.";
// The phone wallet's five minutes ran out before it answered, or as it did: nothing was sent, and nothing is told.
const WALLETCONNECT_TIMED_OUT =
  "The phone wallet didn't answer in time, so nothing was signed or sent. The request is still open: approve it again to pair a new session.";

const RDNS_BY_METHOD: Record<string, string> = {
  metamask: "io.metamask",
  coinbase: "com.coinbase.wallet",
  rabby: "io.rabby",
};

const REJECTION_COPY: Record<RejectionKind, string> = {
  retired_sign_in: "This request uses a retired sign-in method. Update the app that opened it.",
  unsupported_method: "This request uses a method this page can't hand to a wallet.",
  impersonated_sign_in:
    "This request tried to sign a Decentraland identity payload and was blocked.",
  malformed_signature:
    "This request's parameters don't match what your wallet would sign, so it was blocked.",
  malformed_transaction:
    "This request's transaction parameters aren't something your wallet can execute as shown, so it was blocked.",
  unrelayed_call:
    "This page only approves tips, gifts and credits purchases with Decentraland's contracts, and this request asks for something else, so it was blocked.",
  wrong_chain:
    "This request is for another network than the one this site uses for Decentraland, so it was blocked.",
  charge_mismatch:
    "The credits this purchase would take from your balance don't match what it says, so it was blocked.",
};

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

const REQUEST_CHANGED = "The request changed before it was signed. Reopen the link.";
const EXPIRED_BEFORE_SIGNED = "This request expired before it was signed.";
const ACCOUNT_CHANGED = "Your wallet switched accounts before signing. Switch back, then reopen this link.";

const TOO_LARGE_FOR_PAGE =
  "This request is too large to show here in full, so this account can't approve it from this page.";

// What the app is told when a relayed call went to the relayer and nothing says it wasn't sent.
const SUBMISSION_UNCONFIRMED =
  "The transaction was signed and handed to Decentraland's relayer, but no answer says it wasn't sent, so it may still go through. Check the account's activity before trying again.";

const SUBMISSION_NOT_RECORDED =
  "This browser couldn't hold the transaction for this page alone or keep a record of it, so nothing was sent. Try again from an up-to-date browser that allows this site to store data.";

// What a page shows for an answer it couldn't make durable: nothing would hold back another page's claim, so the app
// isn't told, and the request stays open.
// What a page shows when another page of this browser held the request's lock, without recording anything, for longer
// than a claim waits: nothing of this page's went out, and the reader can try again.
const SIGNATURE_NOT_SENT_BUSY =
  "Another tab of this browser was busy with this request, so your signature wasn't sent and nothing went out. Approve it again.";
const ANSWER_NOT_SENT_BUSY = "Another tab of this browser was busy with this request, so your answer wasn't sent. Try again in a moment.";

/** An account of an address's length, to size a claim record before the request's own account is known. */
const ANY_ACCOUNT = `0x${"0".repeat(40)}`;

const ANSWER_NOT_RECORDED =
  "This browser couldn't keep a record of this answer, so the app wasn't told and nothing was sent. The request stays open until it expires; to answer it, try again from an up-to-date browser that allows this site to store data.";

// What a page shows for a relayed request in a browser without Web Locks, or whose storage takes no claim record, before
// any wallet or pairing prompt: nothing there can keep the approval to one tab (auth-relayed-submissions.ts), so it
// isn't approved from there.
const RELAYED_NEEDS_LOCKS =
  "This browser can't keep this approval to a single tab, so nothing was signed or sent, and the app wasn't told. The request stays open until it expires; to approve it, try again from an up-to-date browser that allows this site to store data.";

/**
 * How long a page waits for another page of this browser that is submitting the request's relayed call: past the
 * relayer's own deadline, so a page that is still running has recorded its answer by then.
 */
const SUBMITTER_WAIT_MS = RELAY_POST_DEADLINE_MS + 30_000;

/** Another page, or an earlier attempt, submitted this request's relayed call: this one sends nothing. */
class SubmissionTaken extends Error {}

/** The wallet gave its signature after the request expired: the call isn't sent, and the request shows as expired. */
class SignedAfterExpiry extends Error {}

/** The request was answered, expired or couldn't be looked up when it was checked again, right before the signature. */
class RequestNotPending extends Error {
  constructor(readonly status: Exclude<LoadResult, { kind: "ok" }>) {
    super(status.kind === "error" ? status.message : `The request is ${status.kind}.`);
  }
}

/**
 * The outcome the app is told for a relayed call whose fate is unknown. The relayer's own code and message, when it
 * answered with them, are kept in it.
 */
function unconfirmedOutcome(err: MetaTransactionError | null): SubmissionOutcome {
  const diagnostic = err && err.cause === undefined ? ` The relayer answered ${err.code}: ${err.message}` : "";
  return { error: { code: failureCode(err), message: `${SUBMISSION_UNCONFIRMED}${diagnostic}` } };
}


function formatCountdown(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

type Phase =
  | "loading"
  | "invalid"
  | "not_found"
  | "expired"
  | "fulfilled"
  | "load_error"
  | "unsupported"
  | "ready"
  | "different_account"
  | "signing"
  | "done"
  | "denied"
  | "error"
  // A relayed call was submitted and its outcome is unknown: nothing more is offered for it.
  | "unconfirmed"
  // Another page of this browser is submitting the request's relayed call: its answer is waited for.
  | "submitting_elsewhere"
  // That page still hadn't recorded an answer when the wait ended, and still holds the request: checked again on request.
  | "still_submitting"
  // This browser started answering the request and kept no outcome, and without Web Locks it can't tell whether the page
  // that did is still at it: nothing is told from here.
  | "recovery_unavailable"
  | "deeplink_checking"
  | "deeplink_redirecting"
  | "deeplink_ready"
  | "deeplink_signing"
  | "continue_in_app"
  | "client_login_error"
  | "lookup_unavailable";

/** What a page shows for a request as it ended in this browser (auth-relayed-submissions.ts). */
const ENDING_PHASE: Record<Ending, Phase> = { sent: "done", unknown: "unconfirmed", denied: "denied", failed: "error" };

/** The app's answer for a request the reader declined, on the page or in the wallet. */
const DECLINED: Settlement = { outcome: { error: { code: RPC_USER_REJECTED, message: "Request rejected" } }, ending: "denied" };

export default function AuthRequestRoute() {
  const loaded = useLoaderData<typeof loader>() as LoadedRequest;
  return <AuthRequestPage key={loaded.id} loaded={loaded} />;
}

/** The site's session when it is `account`'s own: the credits ledger answers a purchase's charge only to its buyer. */
function buyerSession(account: unknown) {
  const session = getIdentity();
  return session && typeof account === "string" && isSameAccount(session.signer, account) ? session : null;
}

/** What decides who signs an approval: this site's session and how it signed in. */
function sessionFacts(): SessionFacts {
  return {
    identity: getIdentity(),
    kind: signInKindFor,
    inAppSessionFor: (account) => getThirdwebSession()?.address.toLowerCase() === account.toLowerCase(),
    hasMagicSession,
  };
}

/** The wallet an email or social account approves with: the in-app signer, or Magic's provider. */
async function accountProvider(
  signer: Exclude<ApprovalSigner, { kind: "browser" }>,
  beforeSign: SignGuard,
): Promise<Eip1193Provider> {
  if (signer.kind === "in-app") {
    const session = getThirdwebSession();
    if (!session || session.address.toLowerCase() !== signer.account) {
      throw new Error("Your sign-in on this site has ended. Sign in again, then reopen this link.");
    }
    // The in-app session's token signs: it must still be this browser's when the signature is made.
    const stillThisSession: SignGuard = () => {
      beforeSign();
      const now = getThirdwebSession();
      if (now?.token !== session.token || now.address.toLowerCase() !== signer.account) throw sessionChanged();
    };
    return inAppRequestProvider(
      signer.account,
      makeInAppSigner({ token: session.token, walletAddress: session.address }),
      stillThisSession,
    );
  }
  const apiKey = magicApiKey();
  if (!apiKey) throw new Error("Social sign-in is not configured on this site.");
  const client = await magicClient(apiKey);
  return magicRequestProvider(signer.account, client, beforeSign);
}

function sessionChanged(): WalletError {
  return new WalletError("Your sign-in on this site changed before signing. Sign in again, then reopen this link.", 4100);
}

function AuthRequestPage({ loaded }: { loaded: LoadedRequest }) {
  const [phase, setPhase] = useState<Phase>(() => {
    if (loaded.isDeepLink) {
      return loaded.deepLinkIdValid ? "deeplink_checking" : "client_login_error";
    }
    return loaded.valid ? "loading" : "invalid";
  });
  const [request, setRequest] = useState<ReadyRequest | null>(null);
  // Where the reviewed transaction goes, decided once with the request (auth-request-route.ts): approval dispatches on it.
  const [route, setRoute] = useState<TransactionRoute | null>(null);
  // The tip or gift screen that stands in for the payload of exactly such a relayed call (auth-transfer.ts), built
  // before the review is shown; null keeps the generic card.
  const [transfer, setTransfer] = useState<TransferReview | null>(null);
  // The purchase screen for a credits purchase the page could vouch for whole (auth-credits-review.ts); null keeps the
  // generic card. Its addresses without code ask for an acknowledgment before approving.
  const [credits, setCredits] = useState<CreditsReview | null>(null);
  // A recognized purchase's own deadline (the credit's or the listing's, unix seconds), on its screen and on the generic
  // review alike: a purchase that lapsed must not be signed while the request itself is still alive.
  const [purchaseDeadline, setPurchaseDeadline] = useState<bigint | null>(null);
  // The chain a credits purchase was validated for, on its screen or the generic review: its typed data names it only in
  // the domain's salt, so a phone wallet is paired and asked on it rather than on what the domain alone would say.
  const [purchaseChainId, setPurchaseChainId] = useState<number | null>(null);
  const [callbackAcknowledged, setCallbackAcknowledged] = useState(false);
  // What became of an executed request's answer: the purchase outcome says it, rather than claim more than it knows.
  const [delivery, setDelivery] = useState<SignatureDelivery>("delivering");
  // Bumped to look the request up again after Decentraland's RPC couldn't check its contract.
  const [attempt, setAttempt] = useState(0);
  const [rejection, setRejection] = useState<RequestRejection | null>(null);
  const [mustValidate, setMustValidate] = useState(false);
  const [acknowledged, setAcknowledged] = useState(false);
  const [unverifiable, setUnverifiable] = useState<UnverifiableReason | null>(null);
  const [effectsAcknowledged, setEffectsAcknowledged] = useState(false);
  const [remaining, setRemaining] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(
    loaded.isDeepLink && !loaded.deepLinkIdValid ? INVALID_DEEP_LINK_ID_MESSAGE : null,
  );
  const [expectedAccount, setExpectedAccount] = useState<string | null>(null);
  const [walletName, setWalletName] = useState<string | null>(null);
  // Known on the client only: whether this site offers WalletConnect, and the pairing code while one is shown.
  const [walletConnectReady, setWalletConnectReady] = useState(false);
  const [pairing, setPairing] = useState<{ qrDataUrl: string; uri: string } | null>(null);
  const cancelPairingRef = useRef<(() => void) | null>(null);
  // A phone wallet paired for the approval in progress and has the request.
  const [walletConnectWaiting, setWalletConnectWaiting] = useState(false);
  // Whether the page is still shown: an aborted pairing goes back to the request on Cancel, and shows nothing once left.
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const [identityId, setIdentityId] = useState<string | null>(null);
  const startedRef = useRef(false);
  // The session the deep-link card offers, as last checked: to hand over, or to renew.
  const [sessionStep, setSessionStep] = useState<Exclude<DeepLinkSessionStep, { kind: "sign_in" }> | null>(null);
  // Whether another page frames this one (auth-framing.ts): known on the client only, and nothing is read or posted
  // until it is known not to be.
  const [framed, setFramed] = useState<boolean | null>(null);
  const isApprovingRef = useRef(false);
  const isDenyingRef = useRef(false);
  const isDeepLinkSigningRef = useRef(false);
  const isLeavingRef = useRef(false);
  const isReviewedRef = useRef(true);
  const authApi = useMemo(() => authApiClient(loaded.authApiUrl), [loaded.authApiUrl]);
  const rpc = useMemo(() => trustedRpc(), []);
  const relayChainId = relayChainFor(loaded.host);
  const { disconnect } = useAuth();
  // Whether the page signs this request for the site's own email or social account: read again on each tick of the
  // request's countdown, so a session that ends while the card is open stops saying so.
  const signsInPage = useMemo(
    () => request !== null && approvalSignerFor(request.sender ?? null, sessionFacts()).kind !== "browser",
    [request, remaining],
  );

  useEffect(() => {
    isReviewedRef.current = true;
    return () => {
      isReviewedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setFramed(isFramed());
  }, []);

  // Nothing was answered while the contract couldn't be checked: the request is looked up and reviewed again.
  const onLookAgain = useCallback(() => {
    startedRef.current = false;
    setPhase("loading");
    setAttempt((n) => n + 1);
  }, []);

  // This document's owner of the request's relayed answer (auth-relayed-owner.ts): the one this page claimed, or one a
  // page shown earlier in this document claimed (`adopted`), whose outcome then decides what this page shows. The page
  // only subscribes to it: leaving the page leaves the owner to finish telling the app and to let go of the lock.
  const [owned, setOwned] = useState<{ owner: SubmissionOwner; adopted: boolean } | null>(null);
  useEffect(() => {
    if (!owned) return;
    const { owner, adopted } = owned;
    const show = (view: OwnerView) => {
      setDelivery(view.delivery === "delivered" ? "delivered" : view.delivery === "failed" ? "failed" : "delivering");
      if (!adopted) return;
      if (!view.settlement) {
        setPhase("submitting_elsewhere");
        return;
      }
      const { outcome, ending } = view.settlement;
      if (ending === "failed" && "error" in outcome) setError(outcome.error.message);
      setPhase(ENDING_PHASE[ending]);
    };
    show(owner.view());
    return owner.subscribe(show);
  }, [owned]);

  // Hands a claim on the request to its owner for this document, and shows it here.
  const own = useCallback(
    (claim: SubmissionClaim, sender: string) => {
      const owner = ownSubmission(loaded.id, claim, sender, (to, outcome) =>
        authApi.deliverOutcome(loaded.id, { sender: to, ...outcome }),
      );
      if (mountedRef.current) setOwned({ owner, adopted: false });
      return owner;
    },
    [authApi, loaded.id],
  );

  // Tells the app how the request ended in this browser, from its record. The record stays as the request's marker until
  // the request expires; a report that doesn't get through leaves it undelivered, to be delivered again.
  const deliverSubmission = useCallback(
    async (sender: string, { outcome, ending }: Settlement) => {
      setDelivery("delivering");
      const delivered = await authApi.deliverOutcome(loaded.id, { sender, ...outcome });
      if (delivered) markRelayedSubmissionDelivered(loaded.id, { outcome, ending });
      if (mountedRef.current) setDelivery(delivered ? "delivered" : "failed");
    },
    [authApi, loaded.id],
  );

  // How a relayed request ended in this browser, as recorded: shown, and delivered unless the app already has it,
  // instead of anything to approve.
  const showSubmission = useCallback(
    async (submission: SettledSubmission, fallbackSender: string) => {
      const { outcome, ending } = submission;
      if (ending === "failed" && "error" in outcome) setError(outcome.error.message);
      setPhase(ENDING_PHASE[ending]);
      if (submission.delivered) {
        setDelivery("delivered");
        return;
      }
      await deliverSubmission(submission.sender || fallbackSender, { outcome, ending });
    },
    [deliverSubmission],
  );

  // A relayed request another page of this browser answered, or is answering. One claimed in this document is shown
  // from its owner. Otherwise the page holding the request's lock is waited for rather than guessed: once this page
  // holds the lock, a record still without an outcome was left by a page that never heard back, and is settled as
  // unknown; no record at all means that page sent nothing and let go, so the request is looked up again. A page still
  // holding the lock when the wait ends may yet record a hash: nothing is settled or told for it, and the reader can
  // check again.
  const followSubmission = useCallback(
    async (fallbackSender: string) => {
      const mine = submissionOwner(loaded.id);
      if (mine) {
        setOwned((current) => (current?.owner === mine ? current : { owner: mine, adopted: true }));
        return;
      }
      const recorded = readRelayedSubmission(loaded.id);
      const known = recorded && asSettled(recorded);
      if (known) {
        await showSubmission(known, fallbackSender);
        return;
      }
      setPhase("submitting_elsewhere");
      const settled = await awaitRelayedSubmission(loaded.id, SUBMITTER_WAIT_MS, unconfirmedOutcome(null));
      if (!mountedRef.current) return;
      if (settled === "pending") {
        setPhase("still_submitting");
        return;
      }
      // The page that held the request told the app an outcome this browser couldn't keep.
      if (settled === "delivered") {
        setPhase("fulfilled");
        return;
      }
      if (settled === "unrecoverable") {
        setPhase("recovery_unavailable");
        return;
      }
      if (!settled) {
        onLookAgain();
        return;
      }
      await showSubmission(settled, fallbackSender);
    },
    [showSubmission, onLookAgain, loaded.id],
  );

  // A wallet's answer to a request that isn't relayed, kept once the wallet gave it: the app is told it, and told it
  // again from here if that report didn't get through, without asking the wallet again.
  const directAnswerRef = useRef<{ sender: string; result: unknown } | null>(null);
  const deliverDirectAnswer = useCallback(async () => {
    const answer = directAnswerRef.current;
    if (!answer) return;
    setDelivery("delivering");
    const delivered = await authApi.deliverOutcome(loaded.id, answer);
    if (mountedRef.current) setDelivery(delivered ? "delivered" : "failed");
  }, [authApi, loaded.id]);

  // "Tell the app again" and "Check again": an outcome this page or this document's owner holds is told again; any other
  // is followed.
  const onFollowSubmission = useCallback(() => {
    if (directAnswerRef.current) {
      void deliverDirectAnswer();
      return;
    }
    const owner = owned?.owner;
    if (owner?.view().settlement) {
      owner.deliver();
      return;
    }
    void followSubmission(request?.sender ?? "");
  }, [owned, followSubmission, request, deliverDirectAnswer]);

  // Gives the request a terminal answer that sends nothing through the relayer: a denial, the wallet's refusal, a
  // failure. For a relayed request, the page first claims the request (auth-relayed-submissions.ts): a page that loses
  // to another one (submitting the call, or answered first) follows that page instead of telling the app something
  // else, and a page that can't store the claim record tells the app nothing, since nothing would hold back another
  // page's claim. `show` shows this page's own answer.
  const answerRequest = useCallback(
    async (sender: string, answer: Settlement, show: () => void) => {
      if (route?.kind !== "relayed" || !request) {
        await authApi.reportOutcome(loaded.id, { sender, ...answer.outcome });
        show();
        return;
      }
      const claim = await claimRelayedAnswer(loaded.id, sender, Date.parse(request.expiration));
      if (claim === "taken") {
        // Taken by a page that recorded nothing and held on past the wait: this answer isn't sent, and the reader is told.
        if (!readRelayedSubmission(loaded.id)) {
          setError(ANSWER_NOT_SENT_BUSY);
          setPhase("ready");
          return;
        }
        await followSubmission(sender);
        return;
      }
      if (claim === "unrecorded") {
        setError(ANSWER_NOT_RECORDED);
        setPhase("error");
        return;
      }
      const owner = own(claim, sender);
      show();
      owner.settle(answer);
    },
    [route, request, authApi, loaded.id, followSubmission, own],
  );

  useEffect(() => {
    if (framed !== false || !startsRequestRecovery(loaded) || startedRef.current) return;
    startedRef.current = true;
    let cancelled = false;

    void (async () => {
      const outcome = await recoverAuthRequest(loaded.id, {
        load: authApi.loadRequest,
        requiresValidation: authApi.requiresValidation,
        connectedAddress: () => getConnectedAddress().catch(() => null),
        postOutcome: (id, body) =>
          withDeadline(
            authApi.postOutcome(id, body).then((res) => {
              authApi.discardBody(res);
              return { ok: res.ok };
            }),
            AUTH_API_TIMEOUT_MS,
            { ok: false },
          ),
        // A typed-data request aimed at the Credits contract is signed only when it is exactly a purchase's.
        checkSignature: (method, params) => {
          checkCreditsMetaTransaction(params[1], String(params[0]), relayChainId, method);
        },
        route: (params) =>
          routeTransaction(params, {
            relayChainId,
            isCollection: (address, chainId) => isDecentralandCollection(address, chainId, rpc),
          }),
      });
      if (cancelled) return;

      switch (outcome.kind) {
        case "ready": {
          const review =
            outcome.route?.kind === "relayed"
              ? await transferReview(outcome.route, outcome.request.sender ?? null, {
                  place: (creator) => fetchCreatorPlace(creator),
                  metadata: (collection, tokenId, chainId) => fetchTokenMetadata(collection, tokenId, chainId, rpc),
                })
              : null;
          const purchase =
            outcome.route === null
              ? await creditsReview(outcome.request.method, outcome.request.params, outcome.request.sender ?? null, relayChainId, {
                  identity: buyerSession(outcome.request.sender ?? outcome.request.params[0]),
                  isCollection: (address, chainId) => isDecentralandCollection(address, chainId, rpc),
                  isWithoutCode: async (address, chainId) => (await rpc(chainId, "eth_getCode", [address, "latest"])) === "0x",
                  charge: fetchAuthorizedCharge,
                  rate: (chainId) => readManaUsdRate(chainId, rpc),
                  item: (asset, chainId) =>
                    asset.kind === "collection_item"
                      ? fetchCollectionItem(asset.contractAddress, asset.itemId, chainId)
                      : fetchTokenMetadata(asset.contractAddress, BigInt(asset.tokenId), chainId, rpc),
                })
              : null;
          if (cancelled) return;
          if (purchase?.kind === "refused") {
            // The ledger confirmed the credit debits something this purchase doesn't say, or the purchase stopped being one
            // this page signs (its credit or listing expired since loading): refused, and the app is told.
            const sender = outcome.request.sender ?? String(outcome.request.params[0] ?? "");
            if (sender) await authApi.reportOutcome(loaded.id, { sender, error: rejectionOutcome(purchase.rejection) });
            if (cancelled) return;
            setRejection(purchase.rejection);
            setPhase("unsupported");
            return;
          }
          setTransfer(review);
          setCredits(purchase?.kind === "screen" ? purchase.review : null);
          setPurchaseDeadline(
            purchase?.kind === "screen" ? purchase.review.purchase.expiresAt : purchase?.kind === "generic" ? purchase.expiresAt : null,
          );
          setPurchaseChainId(
            purchase?.kind === "screen" ? purchase.review.chainId : purchase?.kind === "generic" ? purchase.chainId : null,
          );
          setRoute(outcome.route);
          setRequest(outcome.request);
          setMustValidate(outcome.needsValidation);
          setUnverifiable(outcome.unverifiable);
          // Still pending, but this browser already handed its relayed call to the relayer: the app wasn't told what
          // became of it. Only that is delivered again; nothing is offered to sign or relay a second time.
          if (readRelayedSubmission(loaded.id)) {
            void followSubmission(outcome.request.sender ?? "");
            return;
          }
          setPhase("ready");
          return;
        }
        case "rejected":
          setRejection(outcome.rejection);
          setPhase("unsupported");
          return;
        case "error":
          setError(outcome.message);
          setPhase("load_error");
          return;
        default:
          setPhase(outcome.kind);
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [framed, loaded.id, loaded.valid, authApi, rpc, relayChainId, attempt, followSubmission]);

  useEffect(() => {
    if (!request) return;
    // A purchase is void once its credit or its listing lapses, which may be well before the request does.
    const expiresAt = Math.min(Date.parse(request.expiration), purchaseDeadline !== null ? Number(purchaseDeadline) * 1000 : Infinity);
    if (!Number.isFinite(expiresAt)) return;
    const tick = () => {
      const left = expiresAt - Date.now();
      setRemaining(left);
      if (left <= 0) setPhase((prev) => (prev === "ready" ? "expired" : prev));
    };
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [request, purchaseDeadline]);

  // A wallet account approves through WalletConnect when the app asked for it, or when this browser has no wallet of its
  // own: a phone wallet pairs through a code, for this approval only. The approval follows the same rule
  // (pairsPhoneWallet), read again when it starts.
  const viaWalletConnect = pairsPhoneWallet({
    offered: walletConnectReady,
    loginMethod: loaded.loginMethod,
    browserWallet: walletName !== null,
    relayed: route?.kind === "relayed",
    method: request?.method ?? null,
  });

  const onApprove = useCallback(async () => {
    if (!request || isDenyingRef.current) return;
    if (
      approveBlocked({
        isSigning: phase === "signing",
        mustValidate,
        acknowledged,
        // A tip, gift or purchase screen shows the whole call: there is no unread payload to take responsibility for.
        unverifiable: transfer || credits ? null : unverifiable,
        effectsAcknowledged,
      }) ||
      (credits !== null && credits.callbackAddresses.length > 0 && !callbackAcknowledged)
    ) {
      return;
    }
    // The request's own lifetime, and a purchase's: its credit or its listing may lapse first.
    const expired = () =>
      isRequestExpired(request.expiration) || (purchaseDeadline !== null && Date.now() >= Number(purchaseDeadline) * 1000);

    await runExclusive(isApprovingRef, async () => {
      setError(null);
      // Another tab may have submitted this relayed call since the request was loaded.
      if (route?.kind === "relayed" && readRelayedSubmission(loaded.id)) {
        await followSubmission(request.sender ?? "");
        return;
      }
      // Nothing in this browser could keep the call to one tab: no wallet is asked, and no phone is paired.
      if (
        route?.kind === "relayed" &&
        !canAnswerRelayedRequests(loaded.id, request.sender ?? ANY_ACCOUNT, Date.parse(request.expiration))
      ) {
        setError(RELAYED_NEEDS_LOCKS);
        setPhase("error");
        return;
      }
      setPhase("signing");

      // An email or social account signs here, with the site's session; any other account in a browser wallet.
      const signer = approvalSignerFor(request.sender ?? null, sessionFacts());
      if (signer.kind !== "browser" && previewIncomplete(request)) {
        await answerRequest(
          signer.account,
          { outcome: { error: { code: UNSUPPORTED_METHOD, message: TOO_LARGE_FOR_PAGE } }, ending: "failed" },
          () => {
            setError(TOO_LARGE_FOR_PAGE);
            setPhase("error");
          },
        );
        return;
      }
      // The last check before a page-signed signature: the reviewed request, still alive, for the same account the site
      // is still signed in as. The waits before the signature (the validation recheck, Magic's session) leave time for
      // any of them to change.
      const beforeSign: SignGuard = () => {
        if (!isReviewedRef.current) throw new WalletError(REQUEST_CHANGED, 4100);
        if (expired()) throw new WalletError(EXPIRED_BEFORE_SIGNED, 4100);
        const now = approvalSignerFor(request.sender ?? null, sessionFacts());
        if (signer.kind === "browser" || now.kind !== signer.kind || now.account !== signer.account) throw sessionChanged();
      };
      let sender: string;
      let provider: Eip1193Provider;
      // The WalletConnect session this approval paired, closed however the approval ends; and the pairing's abort, which
      // the page leaving or the reader's Cancel triggers: nothing the wallet answers after that is delivered.
      let closeSession: (() => void) | null = null;
      let pairingAborted: AbortSignal | null = null;
      // Read again now: a wallet extension may announce itself after the page loaded.
      const walletHere = hasWallet();
      setWalletName(walletHere ? "wallet" : null);
      // A relayed call is a signature (the relay's MetaTransaction), which a phone wallet can give; a plain transaction
      // can't go over WalletConnect, so it stays with this browser's wallet when there is one.
      const relayed = route?.kind === "relayed" ? route : null;
      const pairsPhone = pairsPhoneWallet({
        offered: walletConnectReady,
        loginMethod: loaded.loginMethod,
        browserWallet: walletHere,
        relayed: relayed !== null,
        method: request.method,
      });
      try {
        if (signer.kind === "browser" && pairsPhone) {
          // Paired for the signature the wallet is asked for, on the chain it signs for, so the wallet's own check of the
          // typed data's domain holds: for a relayed call, its MetaTransaction on the relay's chain; for a credits
          // purchase, the chain it was validated for, which its domain carries in the salt. Any other typed data's salt
          // stays opaque: its chain is the domain's chainId, or mainnet.
          const pairMethod = relayed ? "eth_signTypedData_v4" : request.method;
          const chainId = relayed
            ? relayed.contract.chainId
            : purchaseChainId !== null
              ? purchaseChainId
              : WALLETCONNECT_METHODS.has(request.method)
                ? walletConnectChainFor(request.method, request.params)
                : null;
          // Nothing a phone wallet could sign, or nothing this page could check its signature of: the request stays open
          // for a device that can approve it.
          if (chainId === null) {
            setError(WALLETCONNECT_METHODS.has(request.method) ? WALLETCONNECT_CHAIN : WALLETCONNECT_TRANSACTION);
            setPhase("error");
            return;
          }
          if (!relayed && !walletConnectVerifiable(request.method, request.params)) {
            setError(WALLETCONNECT_UNVERIFIABLE);
            setPhase("error");
            return;
          }
          const controller = new AbortController();
          pairingAborted = controller.signal;
          cancelPairingRef.current = () => controller.abort();
          const session = await pairWalletConnectForApproval(pairMethod, {
            signal: controller.signal,
            chainId,
            account: request.sender ?? undefined,
          });
          // Kept until the approval is done: leaving the page, or Cancel, once the wallet paired still ends its session.
          cancelPairingRef.current = () => {
            controller.abort();
            session.cancel();
          };
          setPairing({ qrDataUrl: session.qrDataUrl, uri: session.uri });
          const paired = await session.account.finally(() => setPairing(null));
          if (!paired) {
            cancelPairingRef.current = null;
            setPhase("ready");
            return;
          }
          closeSession = paired.close;
          // Until the request settles, the reader can still give up on a phone that never shows the prompt.
          setWalletConnectWaiting(true);
          sender = paired.address;
          provider = walletConnectRequestProvider(paired.address, paired.send, () => {
            if (!isReviewedRef.current) throw new WalletError(REQUEST_CHANGED, 4100);
            if (expired()) throw new WalletError(EXPIRED_BEFORE_SIGNED, 4100);
          });
        } else if (signer.kind === "browser") {
          const rdns = RDNS_BY_METHOD[loaded.loginMethod.toLowerCase()] ?? null;
          selectWallet(rdns);
          sender = (await getConnectedAddress()) ?? (await connectWallet());
          provider = walletProvider();
        } else {
          sender = signer.account;
          provider = await accountProvider(signer, beforeSign);
        }
      } catch (err) {
        // A phone's refusal to pair comes in its own words, which whoever scans the code chooses: the page says it in
        // its own. Nothing was signed or told, and the request stays open.
        if (pairingAborted) {
          cancelPairingRef.current = null;
          console.error("The WalletConnect pairing failed", err);
          setError(WALLETCONNECT_NOT_PAIRED);
        } else {
          setError((err as Error)?.message ?? "Couldn't connect your wallet.");
        }
        setPhase("ready");
        return;
      }

      try {
        if (request.sender && !isSameAccount(request.sender, sender)) {
          setExpectedAccount(request.sender);
          setPhase("different_account");
          return;
        }

        const wallet = buildWalletRequest(request, sender);
        if (!wallet.ok) {
          const { rejection } = wallet;
          await answerRequest(sender, { outcome: { error: rejectionOutcome(rejection) }, ending: "failed" }, () => {
            setRejection(rejection);
            setPhase("unsupported");
          });
          return;
        }

        if (mustValidate && (await authApi.validationRequirement(loaded.id)) === false) {
          setMustValidate(false);
        }

        // This browser's wallet is asked again for its account; a WalletConnect session is its own account.
        if (signer.kind === "browser" && !closeSession && !isSameAccount(await getConnectedAddress().catch(() => null), sender)) {
          setExpectedAccount(sender);
          setPhase("different_account");
          return;
        }

        if (!isReviewedRef.current) return;
        if (expired()) {
          setPhase("expired");
          return;
        }

        let executed = false;
        // The owner of this attempt's claim on the request's relayed call (auth-relayed-owner.ts): taken right before the
        // call is posted, it records the relayer's answer, tells the app, and lets go of the lock, whether or not this
        // page is still shown by then.
        const submission: { owner: SubmissionOwner | null } = { owner: null };
        try {
          const result =
            route?.kind === "relayed"
              ? await relayReviewedCall(route, sender, {
                  provider,
                  rpc,
                  // The relay reads the nonce and the account's code before it asks for the signature: the review, its
                  // lifetime and the wallet's account are checked again at that moment. An account the page signs for
                  // checks its own session in its provider, and a WalletConnect session is its own account.
                  beforeSign: async () => {
                    if (!isReviewedRef.current) throw new WalletError(REQUEST_CHANGED, 4100);
                    if (expired()) throw new WalletError(EXPIRED_BEFORE_SIGNED, 4100);
                    if (
                      signer.kind === "browser" &&
                      !closeSession &&
                      !isSameAccount(await getConnectedAddress().catch(() => null), sender)
                    ) {
                      throw new WalletError(ACCOUNT_CHANGED, 4100);
                    }
                    // Nothing is signed for a request another page of this browser submitted, or that is no longer
                    // pending: answered from another device, say, or expired.
                    if (readRelayedSubmission(loaded.id)) throw new SubmissionTaken();
                    const status = await authApi.loadRequest(loaded.id);
                    if (status.kind !== "ok") throw new RequestNotPending(status);
                  },
                  // The signature is in and goes to the relayer now. A Cancel, or the page leaving, that came first ended
                  // the approval: nothing is sent. Nor is it unless this page claims the request's submission: its lock,
                  // which no other page of this browser can take until the relayer's answer is recorded, and its record,
                  // which every page consults before offering anything. From here the call may land, so there is
                  // nothing left to cancel.
                  onSigned: async () => {
                    if (pairingAborted?.aborted) throw new WalletError(REQUEST_CHANGED, 4100);
                    // The claim checks the request's expiry under the lock: a wallet may answer long after it was asked.
                    const claim = await claimRelayedSubmission(loaded.id, sender, Date.parse(request.expiration));
                    if (claim === "taken") throw new SubmissionTaken();
                    if (claim === "expired") throw new SignedAfterExpiry();
                    if (claim === "unavailable") throw new Error(SUBMISSION_NOT_RECORDED);
                    submission.owner = own(claim, sender);
                    if (pairingAborted?.aborted) throw new WalletError(REQUEST_CHANGED, 4100);
                    // And again right before the post, which follows in this same turn.
                    if (expired()) throw new SignedAfterExpiry();
                    if (pairingAborted) cancelPairingRef.current = null;
                    if (mountedRef.current) setWalletConnectWaiting(false);
                  },
                })
              : await provider.request(wallet.request);
          executed = true;
          // A relayed call's hash goes to its owner before anything else here can throw: the owner records it, tells the
          // app, and lets go of the lock (a report that doesn't get through is delivered again, from this page or after
          // a reload, and never by relaying the call a second time).
          submission.owner?.settle({ outcome: { result: String(result) }, ending: "sent" });
          // The page left, or the reader cancelled, while a phone wallet had a signature to give: its late answer is not
          // delivered. A relayed call that got this far was submitted, so its outcome still is.
          if (pairingAborted?.aborted && route?.kind !== "relayed") return;
          // Any other wallet's answer is kept as soon as it is in, before anything else here can throw: the app is told
          // it, and told it again from here if that report doesn't get through, without asking the wallet again.
          if (!submission.owner) directAnswerRef.current = { sender, result };
          setDelivery("delivering");
          setPhase("done");
          // The creator is told about a tip by the node, which only takes the tipper's own signature: the site's session,
          // when it is that account. The notice is a courtesy that can't change the tip: it runs on its own, and nothing
          // it reads can stop the app being told.
          if (transfer?.kind === "tip" && typeof result === "string") {
            try {
              const identity = getIdentity();
              if (identity && isSameAccount(identity.signer, sender)) void notifyTip(identity, result);
            } catch (err) {
              console.error("The tip notice couldn't read the session", err);
            }
          }
          if (submission.owner) return;
          await deliverDirectAnswer();
        } catch (err) {
          if (executed) {
            console.error("Error delivering the outcome of an executed wallet interaction", err);
            // A relayed call's owner tells the app on its own, and shows how that went.
            if (!submission.owner) setDelivery("failed");
            return;
          }
          // The relay wraps what went wrong in a MetaTransactionError; the wallet's own error, when there was one, is its
          // cause, and carries the code the app is told.
          const cause = err instanceof MetaTransactionError && err.cause !== undefined ? err.cause : err;
          const owner = submission.owner;
          if (owner) {
            // The relayer has the signed call, or may have, and nothing says it wasn't sent: it may still land. Neither a
            // failure nor a fresh approval would be true to that, so the app is told the outcome is unknown, which also
            // answers the request. The record keeps it, so a reload offers nothing to approve.
            if (err instanceof MetaTransactionError && err.indeterminate) {
              setPhase("unconfirmed");
              owner.settle({ outcome: unconfirmedOutcome(err), ending: "unknown" });
              return;
            }
            // Nothing was posted: the request expired, or the reader cancelled, once the signature was in. The request
            // isn't answered, so its record would only hold back a new approval.
            if (cause instanceof SignedAfterExpiry || pairingAborted?.aborted) {
              owner.abandon();
            } else {
              // The relayer refused the call and said nothing of it was sent (`not_sent`): that refusal is the request's
              // answer, recorded under the claim as a hash would be.
              const message = (err as Error)?.message ?? "The relayer couldn't send the transaction.";
              setError(message);
              setPhase("error");
              owner.settle({ outcome: { error: { code: failureCode(cause), message } }, ending: "failed" });
              return;
            }
          }
          // Another page, or an earlier attempt, answered first: what became of the request is shown instead.
          if (cause instanceof SubmissionTaken) {
            // Taken by a page that recorded nothing and held on past the wait: nothing went out, and nothing is told.
            if (!readRelayedSubmission(loaded.id)) {
              setError(SIGNATURE_NOT_SENT_BUSY);
              setPhase("ready");
              return;
            }
            await followSubmission(sender);
            return;
          }
          // The signature came back after the request expired: nothing was sent, and the request can't be answered.
          if (cause instanceof SignedAfterExpiry) {
            if (mountedRef.current) setPhase("expired");
            return;
          }
          // Checked again right before the signature, the request was no longer pending: nothing was signed or sent, and
          // nothing is reported. A lookup that failed leaves the request to approve again.
          if (cause instanceof RequestNotPending) {
            if (cause.status.kind === "error") {
              setError(cause.message);
              setPhase("ready");
            } else {
              setPhase(cause.status.kind);
            }
            return;
          }
          // The page left, or the reader cancelled, which ended the session: nothing to report, and the request still
          // waits. A Cancel goes back to the request; a page that left has nothing to show.
          if (pairingAborted?.aborted) {
            if (mountedRef.current) setPhase("ready");
            return;
          }
          // The phone wallet answered with another account's signature, or with no signature at all (a refusal, an error,
          // its session's five minutes running out): nothing was sent, and nothing is told, since whoever scans the code
          // can pair as the request's account. The request still waits.
          if (cause instanceof SignedByAnotherAccount || cause instanceof PhoneWalletDidNotSign) {
            if (mountedRef.current) {
              setError(phoneAnswerMessage(cause));
              setPhase("ready");
            }
            return;
          }
          // The wallet refused, or failed before anything was sent. For a relayed request that answer goes through its
          // lock and record: a page that lost to another one follows it.
          if (isUserRejection(cause)) {
            await answerRequest(sender, DECLINED, () => setPhase("denied"));
            return;
          }
          const message = (err as Error)?.message ?? "The wallet couldn't complete the request.";
          await answerRequest(sender, { outcome: { error: { code: failureCode(cause), message } }, ending: "failed" }, () => {
            setError(message);
            setPhase("error");
          });
        }
      } finally {
        closeSession?.();
        if (pairingAborted) cancelPairingRef.current = null;
        if (mountedRef.current) setWalletConnectWaiting(false);
      }
    });
  }, [
    request,
    route,
    transfer,
    credits,
    purchaseDeadline,
    purchaseChainId,
    own,
    answerRequest,
    deliverDirectAnswer,
    followSubmission,
    callbackAcknowledged,
    phase,
    mustValidate,
    acknowledged,
    unverifiable,
    effectsAcknowledged,
    loaded.id,
    loaded.loginMethod,
    authApi,
    rpc,
    walletConnectReady,
  ]);

  const onDeny = useCallback(async () => {
    // A decline waits for no approval under way, nor an approval for a decline: one answer at a time from this page.
    if (!request || isApprovingRef.current) return;

    await runExclusive(isDenyingRef, async () => {
      const relayed = route?.kind === "relayed";
      // A relayed request this browser already answered, or is answering: what became of it is shown instead.
      if (relayed && readRelayedSubmission(loaded.id)) {
        await followSubmission(request.sender ?? "");
        return;
      }
      if (!relayed) setPhase("denied");
      const signer = approvalSignerFor(request.sender ?? null, sessionFacts());
      const connected = signer.kind === "browser" ? await getConnectedAddress().catch(() => null) : signer.account;
      const sender = denialSender(request, connected);
      // Through the request's lock and record, as any other answer to it: a page submitting its call, or one that
      // answered first, wins, and this one follows it.
      if (relayed && sender) {
        await answerRequest(sender, DECLINED, () => setPhase("denied"));
        return;
      }
      setPhase("denied");
      if (sender) await authApi.postOutcome(loaded.id, { sender, ...DECLINED.outcome }).then(authApi.discardBody, () => null);
    });
  }, [request, route, loaded.id, authApi, followSubmission, answerRequest]);

  // A deep-link sign-in hands the app this browser's own session, whatever it signed in with (a wallet, email or a
  // social provider), as upstream's page posts the identity its login made. Only a visitor without a live session is
  // sent to sign in on their own; a signed-in one decides on the card, so opening a link never signs anyone out.
  const checkSession = useCallback(
    () => {
      const identity = getIdentity();
      return deepLinkSessionStep(identity, identity ? signInKindFor(identity.signer) : null, loaded.loginMethod);
    },
    [loaded.loginMethod],
  );

  // Leaves for the sign-in page, which brings the visitor back here. `signOutFirst` only ever comes from a click on the
  // card (another account, the app's method, a fresh session): the sign-in page sends a signed-in visitor straight back.
  const goToSignIn = useCallback(
    async (signOutFirst: boolean) => {
      // Once per page: the check runs twice under StrictMode.
      if (isLeavingRef.current) return;
      isLeavingRef.current = true;
      setPhase("deeplink_redirecting");
      if (signOutFirst) {
        await disconnect();
        // A session this page cannot end (one the host owns) would come straight back from the sign-in page.
        const left = getIdentity();
        if (left && !isIdentityExpired(left)) {
          isLeavingRef.current = false;
          setSessionStep(null);
          setError(SIGN_OUT_FAILED_MESSAGE);
          setPhase("client_login_error");
          return;
        }
      }
      window.location.replace(
        deepLinkLoginPath(window.location.pathname + window.location.search, loaded.loginMethod),
      );
    },
    [disconnect, loaded.loginMethod],
  );

  useEffect(() => {
    if (phase !== "deeplink_checking" || framed !== false) return;
    const step = checkSession();
    if (step.kind === "sign_in") {
      void goToSignIn(false);
      return;
    }
    setSessionStep(step);
    setPhase("deeplink_ready");
  }, [phase, framed, checkSession, goToSignIn]);

  const onDeepLinkContinue = useCallback(async () => {
    if (sessionStep?.kind !== "continue") return;
    // The card may have been open for a while: the session this browser holds now, against the clock now, is the one
    // handed over, and only the one the visitor confirmed. Anything else is shown again for a fresh decision.
    const step = checkSession();
    if (step.kind !== "continue" || !isSameHandoff(step.identity, sessionStep.identity)) {
      setSessionStep(null);
      setError(null);
      setPhase("deeplink_checking");
      return;
    }
    const current = step.identity;

    await runExclusive(isDeepLinkSigningRef, async () => {
      setError(null);
      setPhase("deeplink_signing");

      // Loaded inside the post, so a chunk that fails to load ends on the error screen like a failed post.
      const outcome = await handOffIdentity(current, async (identity) => {
        const { postIdentityHandoff } = await import("@/data/lib/auth/deeplink-identity");
        return handoffWithDeadline((opts) =>
          postIdentityHandoff(identity, loaded.authApiUrl, {
            ...opts,
            authRequestId: identityBindingFor(loaded),
          }),
        );
      });

      if (outcome.kind === "ok") {
        setIdentityId(outcome.identityId);
        setPhase("continue_in_app");
      } else {
        setError(outcome.message);
        setPhase("client_login_error");
      }
    });
  }, [sessionStep, checkSession, loaded]);

  const onRetryClientLogin = useCallback(() => {
    if (sessionStep?.kind === "continue") {
      void onDeepLinkContinue();
    } else {
      window.location.reload();
    }
  }, [sessionStep, onDeepLinkContinue]);

  useEffect(() => {
    setWalletName(hasWallet() ? "wallet" : null);
    setWalletConnectReady(hasWalletConnect());
    return () => cancelPairingRef.current?.();
  }, []);

  if (framed) {
    return (
      <Terminal title="Open this page in its own tab">
        This page can&#x2019;t be used inside another page. Open the link in a new tab to continue.
      </Terminal>
    );
  }

  if (phase === "loading") {
    return (
      <div style={card}>
        <p style={subtle}>Loading the sign-in request&#x2026;</p>
      </div>
    );
  }

  if (phase === "invalid" || phase === "not_found") {
    return (
      <Terminal title="This sign-in link isn't valid">
        The request link is malformed or no longer exists. Start the sign-in again from the app on
        your device.
      </Terminal>
    );
  }

  if (phase === "expired") {
    return (
      <Terminal title="This request expired">
        Sign-in requests only last a few minutes. Start a new one from the app on your device.
      </Terminal>
    );
  }

  if (phase === "fulfilled") {
    return (
      <Terminal title="This request was already handled">
        It was completed once already. If that wasn't you, start a fresh sign-in from your device.
      </Terminal>
    );
  }

  if (phase === "unsupported") {
    return (
      <Terminal title="This request can't be approved">
        {rejection ? REJECTION_COPY[rejection.kind] : error}
        {rejection ? (
          <>
            <br />
            <span style={{ ...chip, whiteSpace: "pre-wrap", wordBreak: "break-word" }}>
              {truncateForDisplay(escapeUnreadableTypedDataText(rejection.message))}
            </span>
          </>
        ) : null}
      </Terminal>
    );
  }

  if (phase === "lookup_unavailable") {
    return (
      <Terminal
        title="We couldn't verify this request yet"
        action={
          <button style={button} onClick={onLookAgain}>
            Try again
          </button>
        }
      >
        Decentraland&#x2019;s network couldn&#x2019;t be reached to check the contract this request targets. Nothing was
        signed or sent, and the request is still waiting. Try again in a moment.
      </Terminal>
    );
  }

  if (phase === "load_error") {
    return (
      <Terminal title="Couldn't load the request">
        {error ?? "Something went wrong reaching the sign-in server."}
      </Terminal>
    );
  }

  if (phase === "client_login_error") {
    return (
      <Terminal
        title="Couldn't complete the sign-in"
        action={
          <button style={button} onClick={onRetryClientLogin}>
            Try again
          </button>
        }
      >
        Something went wrong handing your sign-in to the app.
        {error ? (
          <>
            <br />
            <span style={{ color: "#ff5c77" }} role="alert">
              {error}
            </span>
          </>
        ) : null}
      </Terminal>
    );
  }

  if (phase === "continue_in_app") {
    return (
      <ContinueInApp
        appName={loaded.target.appName}
        deepLinkUrl={getSigninDeeplink(
          loaded.target.deepLink,
          identityId ?? "",
          loaded.bridgeOnly,
          loaded.id,
        )}
      />
    );
  }

  if (phase === "deeplink_checking" || phase === "deeplink_redirecting") {
    return (
      <div style={card}>
        <h2 style={{ margin: "0 0 4px" }}>{`Sign in to ${loaded.target.appName}`}</h2>
        <p style={subtle}>
          {phase === "deeplink_redirecting" ? "Taking you to sign in\u{2026}" : "Checking your sign-in\u{2026}"}
        </p>
      </div>
    );
  }

  if ((phase === "deeplink_ready" || phase === "deeplink_signing") && sessionStep) {
    const option = sessionStep.kind === "continue" ? requestedOption(sessionStep.requestedMethod) : null;
    return (
      <DeepLinkContinueCard
        appName={loaded.target.appName}
        host={loaded.host}
        account={sessionStep.identity.signer}
        renew={sessionStep.kind === "renew"}
        requestedMethod={option ? OPTION_TITLES[option] : null}
        isSigningIn={phase === "deeplink_signing"}
        error={error}
        onContinue={() => void onDeepLinkContinue()}
        onSignInAgain={() => void goToSignIn(true)}
      />
    );
  }

  if (phase === "different_account") {
    return (
      <Terminal title="Wrong wallet connected">
        This request is for{" "}
        <span style={chip}>{shorten(expectedAccount ?? request?.sender ?? "")}</span>. Switch to
        that account in your wallet, then reopen this link.
      </Terminal>
    );
  }

  if (credits && (phase === "denied" || phase === "done")) {
    return (
      <>
        <CreditsPurchaseOutcome review={credits} outcome={phase === "done" ? "signed" : "cancelled"} delivery={delivery} />
        {phase === "done" && delivery === "failed" ? (
          <div style={card}>
            <DeliveryRetry onRetry={onFollowSubmission} />
          </div>
        ) : null}
      </>
    );
  }

  if (transfer && (phase === "denied" || phase === "done")) {
    return (
      <>
        <TransferOutcome review={transfer} outcome={phase === "done" ? "sent" : "cancelled"} />
        {delivery === "failed" ? (
          <div style={card}>
            <DeliveryRetry onRetry={onFollowSubmission} />
          </div>
        ) : null}
      </>
    );
  }

  if (phase === "denied") {
    return (
      <Terminal
        title="You declined the request"
        action={route?.kind === "relayed" && delivery === "failed" ? <DeliveryRetry onRetry={onFollowSubmission} /> : undefined}
      >
        Nothing was signed or sent. You can close this tab.
      </Terminal>
    );
  }

  if (phase === "done") {
    return (
      <Terminal title="Approved" action={delivery === "failed" ? <DeliveryRetry onRetry={onFollowSubmission} /> : undefined}>
        {delivery === "delivered"
          ? "You're all set. Return to the app that asked for this. You can close this tab."
          : delivery === "failed"
            ? "Your wallet approved it. Keep this tab open until the app has been told."
            : "Your wallet approved it. Telling the app that asked for this\u2026"}
      </Terminal>
    );
  }

  if (phase === "error") {
    return (
      <Terminal
        title="The request couldn't be completed"
        action={route?.kind === "relayed" && delivery === "failed" ? <DeliveryRetry onRetry={onFollowSubmission} /> : undefined}
      >
        {error ?? "The wallet reported an error."}
      </Terminal>
    );
  }

  if (phase === "submitting_elsewhere") {
    const what = transfer?.kind === "tip" ? "This tip" : transfer?.kind === "gift" ? "This gift" : "This request";
    return (
      <Terminal title={`${what} is being sent from another tab`}>
        Another tab of this browser handed it to Decentraland and is waiting for the answer. This page shows what became
        of it as soon as that tab hears back. Nothing more needs approving.
      </Terminal>
    );
  }

  if (phase === "still_submitting") {
    const what = transfer?.kind === "tip" ? "This tip" : transfer?.kind === "gift" ? "This gift" : "This request";
    return (
      <Terminal title={`${what} is still being sent from another tab`} action={<CheckAgain onCheck={onFollowSubmission} />}>
        Another tab of this browser handed it to Decentraland and hasn&#x2019;t heard back yet. That tab may be asleep: open
        it, or check again here in a moment. Nothing more needs approving.
      </Terminal>
    );
  }

  if (phase === "recovery_unavailable") {
    const what = transfer?.kind === "tip" ? "the tip" : transfer?.kind === "gift" ? "the gift" : "this request";
    return (
      <Terminal title={`We can't tell what became of ${what} from here`}>
        This browser started answering it but kept no record of how it ended, and it can&#x2019;t tell whether the tab that
        did is still at it, so nothing more is sent or told from here. Check your wallet&#x2019;s activity; the request
        expires on its own.
      </Terminal>
    );
  }

  if (phase === "unconfirmed") {
    const what = transfer?.kind === "tip" ? "the tip" : transfer?.kind === "gift" ? "the gift" : "it";
    return (
      <Terminal
        title={`We couldn't confirm ${what} was sent`}
        action={delivery === "failed" ? <DeliveryRetry onRetry={onFollowSubmission} /> : undefined}
      >
        Your wallet signed it and it went to Decentraland to be sent, but Decentraland couldn&#x2019;t say whether it went
        out, so it may still go through. Check your wallet&#x2019;s activity before you try again, so it isn&#x2019;t sent twice.
      </Terminal>
    );
  }

  if (!request) return null;

  if (credits) {
    return (
      <>
        <CreditsPurchaseCard
          review={credits}
          code={request.code}
          remaining={remaining !== null ? formatCountdown(remaining) : null}
          mustValidate={mustValidate}
          acknowledged={acknowledged}
          onAcknowledged={setAcknowledged}
          callbackAcknowledged={callbackAcknowledged}
          onCallbackAcknowledged={setCallbackAcknowledged}
          error={error}
          isSigning={phase === "signing"}
          blocked={
            approveBlocked({
              isSigning: phase === "signing",
              mustValidate,
              acknowledged,
              unverifiable: null,
              effectsAcknowledged,
            }) ||
            (credits.callbackAddresses.length > 0 && !callbackAcknowledged)
          }
          onApprove={onApprove}
          onDeny={onDeny}
        />
        <WalletConnectPanel pairing={pairing} waiting={walletConnectWaiting} onCancel={() => cancelPairingRef.current?.()} />
      </>
    );
  }

  if (transfer) {
    return (
      <>
        <TransferConfirmCard
          review={transfer}
          code={request.code}
          remaining={remaining !== null ? formatCountdown(remaining) : null}
          mustValidate={mustValidate}
          acknowledged={acknowledged}
          onAcknowledged={setAcknowledged}
          error={error}
          isSigning={phase === "signing"}
          blocked={approveBlocked({
            isSigning: phase === "signing",
            mustValidate,
            acknowledged,
            unverifiable: null,
            effectsAcknowledged,
          })}
          onApprove={onApprove}
          onDeny={onDeny}
        />
        <WalletConnectPanel pairing={pairing} waiting={walletConnectWaiting} onCancel={() => cancelPairingRef.current?.()} />
      </>
    );
  }

  return (
    <ApprovalCard
      host={loaded.host}
      request={request}
      remaining={remaining}
      mustValidate={mustValidate}
      acknowledged={acknowledged}
      onAcknowledged={setAcknowledged}
      unverifiable={unverifiable}
      effectsAcknowledged={effectsAcknowledged}
      onEffectsAcknowledged={setEffectsAcknowledged}
      error={error}
      isSigning={phase === "signing"}
      walletDetected={walletName !== null}
      signsInPage={signsInPage}
      viaWalletConnect={viaWalletConnect && !signsInPage}
      pairing={pairing}
      walletConnectWaiting={walletConnectWaiting}
      onCancelPairing={() => cancelPairingRef.current?.()}
      relayed={route?.kind === "relayed" ? relayedFacts(route) : null}
      onApprove={onApprove}
      onDeny={onDeny}
    />
  );
}

/**
 * A phone wallet's approval in progress: the pairing code until it pairs, then Cancel until it answers (a wallet that
 * never shows the prompt can't hold the reader).
 */
function WalletConnectPanel({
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
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }}>Approve this request</h2>
      <p style={subtle}>
        The app on your device is asking your wallet to approve the action below on{" "}
        <strong>{host}</strong>.
      </p>

      <div style={codeBox}>
        <div style={codeDigits}>{String(request.code).padStart(2, "0")}</div>
        <div style={codeLabel}>Verification code</div>
      </div>
      <p style={{ ...subtle, fontSize: 14, marginTop: 0 }}>
        Only continue if this code matches the one shown on your device. If it doesn't, close this
        tab {"\u{2014}"} someone may be trying to trick you.
      </p>

      <p
        id="auth-payload-label"
        style={{ ...subtle, fontWeight: 600, color: "#fcfcfc", margin: "18px 0 4px", textAlign: "left" }}
      >
        {summary.title}
      </p>
      {isTransaction ? null : (
        <p style={{ ...subtle, fontSize: 13, textAlign: "left", margin: "0 0 6px" }}>
          Wallet method <span style={chip}>{request.method}</span>
        </p>
      )}
      <pre
        style={detailBox}
        ref={detailRef}
        onScroll={measureDetail}
        role="region"
        aria-labelledby="auth-payload-label"
        tabIndex={0}
      >
        {summary.detail}
      </pre>
      {summary.note ? (
        <p style={{ ...subtle, fontSize: 13, textAlign: "left", margin: "-8px 2px 16px" }}>
          {summary.note}
        </p>
      ) : null}
      {relayed ? (
        <div role="note" aria-label="What this call does" style={{ textAlign: "left", margin: "-6px 2px 16px" }}>
          <dl style={{ margin: 0, fontSize: 13 }} data-testid="relayed-facts">
            {relayed.map((fact) => (
              <div key={fact.label} style={{ display: "flex", gap: 8, marginBottom: 4 }}>
                <dt style={{ ...subtle, fontSize: 13, minWidth: 92 }}>{fact.label}</dt>
                <dd style={{ margin: 0, wordBreak: "break-all", color: "#fcfcfc" }}>{fact.value}</dd>
              </div>
            ))}
          </dl>
          <p style={{ ...subtle, fontSize: 13, margin: "6px 0 0" }}>
            Decentraland sends it and pays the network fee: you sign a message, not a transaction.
          </p>
        </div>
      ) : null}

      {request.sender ? (
        <p style={{ ...subtle, fontSize: 13 }}>
          For account <span style={chip}>{shorten(request.sender)}</span>
        </p>
      ) : null}

      {remaining !== null ? (
        <p style={{ ...subtle, fontSize: 13 }}>Expires in {formatCountdown(remaining)}</p>
      ) : null}

      {mustValidate ? (
        <label style={ackRow}>
          <input
            type="checkbox"
            checked={acknowledged}
            onChange={(event) => onAcknowledged(event.target.checked)}
            style={{ marginTop: 3 }}
          />
          <span>I confirm the code above matches the one shown on my device.</span>
        </label>
      ) : null}

      {unverifiable !== null ? (
        <>
          <p style={{ ...subtle, fontSize: 14, textAlign: "left", margin: "14px 2px 0" }} role="note">
            {UNVERIFIABLE_NOTICE[unverifiable]}
          </p>
          {ackBlocked ? (
            <p style={{ ...subtle, fontSize: 13, textAlign: "left", margin: "8px 2px 0" }}>
              Scroll to the end of the content before continuing.
            </p>
          ) : null}
          <div style={warningBox} role="alert">
            <p style={warningTitle}>{MALICIOUS_REQUEST_TITLE}</p>
            <ul style={warningList}>
              {requestWarnings(request.method).map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          </div>
          <label style={ackRow}>
            <input
              type="checkbox"
              checked={effectsAcknowledged}
              disabled={ackBlocked}
              onChange={(event) => onEffectsAcknowledged(event.target.checked)}
              style={{ marginTop: 3 }}
            />
            <span>
              I have read everything above and I take full responsibility for what this action does
              with my wallet, including any loss of assets.
            </span>
          </label>
        </>
      ) : null}

      {error ? (
        <p style={{ ...subtle, color: "#ff5c77", marginTop: 12 }} role="alert">
          {error}
        </p>
      ) : null}

      {tooLargeForPage ? (
        <p style={{ ...subtle, color: "#ff5c77", marginTop: 12 }} role="note">
          {TOO_LARGE_FOR_PAGE}
        </p>
      ) : null}

      <WalletConnectPanel pairing={pairing} waiting={walletConnectWaiting} onCancel={onCancelPairing} />

      <button style={button} onClick={onApprove} disabled={blocked || ackBlocked || tooLargeForPage}>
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
      <button style={denyButton} onClick={onDeny} disabled={isSigning}>
        Deny
      </button>

      {!walletDetected && !signsInPage && !viaWalletConnect ? (
        <p style={{ ...subtle, fontSize: 13, marginTop: 12 }}>
          No wallet detected in this browser. Approving will prompt you to connect one.
        </p>
      ) : null}

      <p style={brandFooter}>
        This page approves a single request from a Decentraland app. Your wallet key never leaves
        your wallet.
      </p>
    </div>
  );
}

/** A submission another tab still holds: looked at again on request, with nothing signed, sent or told meanwhile. */
function CheckAgain({ onCheck }: { onCheck: () => void }) {
  return (
    <div className={actions.action}>
      <Button size="md" onClick={onCheck}>
        Check again
      </Button>
    </div>
  );
}

/** An outcome the app hasn't been told yet: delivered again on request, with nothing signed or sent again. */
function DeliveryRetry({ onRetry }: { onRetry: () => void }) {
  return (
    <div className={actions.action}>
      <p className={actions.hint}>The app that asked for this hasn&#x2019;t been told yet.</p>
      <Button size="md" onClick={onRetry}>
        Tell the app again
      </Button>
    </div>
  );
}

function Terminal({
  title,
  children,
  action,
}: {
  title: string;
  children: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div style={card}>
      <h2>{title}</h2>
      <p style={subtle}>{children}</p>
      {action}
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
    <div style={card}>
      <h2 style={{ margin: "0 0 4px" }}>{`Sign in to ${appName}`}</h2>
      <p style={subtle}>
        {`${appName} on this device is waiting for you to sign in. You're signed in on `}
        <strong>{host}</strong> as:
        <br />
        <span style={{ ...chip, wordBreak: "break-all" }}>{account}</span>
      </p>
      {renew ? (
        <p style={{ ...subtle, fontSize: 14 }}>
          This session ends in less than a day, so it can&#x2019;t be handed to the app. Sign in again to start a fresh
          one.
        </p>
      ) : (
        <>
          {requestedMethod ? (
            <p style={{ ...subtle, fontSize: 14 }}>{`${appName} asked you to sign in with ${requestedMethod}.`}</p>
          ) : null}
          <p style={{ ...subtle, fontSize: 14 }}>
            {`Continue only if you started this sign-in in ${appName}: it signs the app in with this account, sharing this browser's session. It costs nothing and moves no funds.`}
          </p>
        </>
      )}

      {error ? (
        <p style={{ ...subtle, color: "#ff5c77", marginTop: 12 }} role="alert">
          {error}
        </p>
      ) : null}

      {renew ? (
        <button style={button} onClick={onSignInAgain} disabled={isSigningIn}>
          Sign in again
        </button>
      ) : (
        <>
          <button style={button} onClick={onContinue} disabled={isSigningIn}>
            {isSigningIn ? "Signing you in\u{2026}" : "Continue"}
          </button>
          <button style={denyButton} onClick={onSignInAgain} disabled={isSigningIn}>
            {requestedMethod ? `Sign in with ${requestedMethod}` : "Use another account"}
          </button>
        </>
      )}

      <p style={brandFooter}>This page signs you in to a Decentraland app on this device.</p>
    </div>
  );
}

const CONTINUE_COUNTDOWN_SECONDS = 5;

// Sign-in has already succeeded here, so a launch the page can't confirm is never reported as a
// failure: the browser's "Open the app?" prompt keeps the page in focus, which looks the same
// as a launch that didn't happen.
function ContinueInApp({ appName, deepLinkUrl }: { appName: string; deepLinkUrl: string }) {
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
    <div style={card}>
      <h2>Sign-in successful</h2>
      <p style={subtle}>{status}</p>
      <button style={button} onClick={() => void attemptDeepLink()}>
        {`Return to ${appName}`}
      </button>
      {launchUnconfirmed ? (
        <p style={brandFooter}>
          <a href={deepLinkUrl} style={{ color: "inherit" }}>
            Open the link directly
          </a>
        </p>
      ) : null}
    </div>
  );
}

function shorten(address: string): string {
  if (!address) return address;
  const cut =
    address.length < 12
      ? address
      : `${address.slice(0, 6)}\u{2026}${address.slice(-4)}`;
  return escapeUnreadableTypedDataText(cut);
}

/** A WalletConnect session's own deadline (web-core's `TimeoutError`), which came before anything was posted. */
function isSessionTimeout(err: unknown): boolean {
  return (err as { name?: unknown } | null)?.name === "TimeoutError";
}

/** What the page says for a phone wallet's answer that ends nothing. */
function phoneAnswerMessage(cause: SignedByAnotherAccount | PhoneWalletDidNotSign): string {
  if (cause instanceof SignedByAnotherAccount) return cause.message;
  if (isSessionTimeout(cause.walletError)) return WALLETCONNECT_TIMED_OUT;
  if (isUserRejection(cause.walletError)) return PHONE_DECLINED;
  return PHONE_DID_NOT_SIGN;
}

function isUserRejection(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const code = (err as { code?: number }).code;
  if (code === 4001 || code === -32003) return true;
  const message = (err as { message?: string }).message ?? "";
  return /user rejected|user denied|rejected the request/i.test(message);
}
