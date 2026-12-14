import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { data, useLoaderData } from "react-router";

import { readStoredReferrer } from "@/core/lib/referrer";
import { attributeInvitedSignIn } from "@/data/lib/catalyst/social/referrals";
import { useAuth } from "@/data/lib/auth/context";
import { isIdentityExpired } from "@/data/lib/auth/expiry";
import { getIdentity } from "@/data/lib/auth/session";
import { magicApiKey } from "@/data/lib/auth/magic-config";
import { hasMagicSession, magicClient } from "@/data/lib/auth/magic-session";
import { signInKindFor } from "@/data/lib/auth/signin-kind";
import { getThirdwebSession, makeInAppSigner } from "@/data/lib/auth/thirdweb";
import { MetaTransactionError, RelayRefusedError } from "@/data/lib/creators/chain/metaTransaction";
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
  resolveAuthApiUrl,
  startsRequestRecovery,
  type DeepLinkSessionStep,
  type DeepLinkTarget,
} from "../lib/auth-deeplink";
import { isFramed, NO_FRAMES } from "../lib/auth-framing";
import { OPTION_TITLES, requestedOption } from "@/features/auth/login/options";
import { runExclusive } from "../lib/auth-reentrancy";
import { hasWalletConnect, pairWalletConnectForApproval } from "@/data/lib/auth/walletconnect";
import {
  pairsPhoneWallet,
  PhoneWalletDidNotSign,
  SignedByAnotherAccount,
  walletConnectVerifiable,
  WALLETCONNECT_METHODS,
  walletConnectApprovalChain,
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
  denialSender,
  isSameAccount,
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
  type RelayView,
} from "../lib/auth-request-recovery";
import styles from "../lib/auth-request.module.css";
import {
  ApprovalCard,
  CheckAgain,
  ContinueInApp,
  DeepLinkContinueCard,
  DeliveryRetry,
  formatCountdown,
  previewIncomplete,
  shorten,
  Terminal,
  TerminalAction,
  TOO_LARGE_FOR_PAGE,
  WalletConnectPanel,
} from "../lib/auth-request-views";
import { isDecentralandCollection, relayChainFor, trustedRpc } from "../lib/auth-relay-contracts";
import { relayReviewedCall, RELAY_IN_FLIGHT, REQUEST_ANSWERED } from "../lib/auth-request-relay";
import type { SubmissionOwner } from "../lib/auth-relayed-owner";
import {
  canAnswerRelayedRequests,
  claimRelayedSubmission,
  readRelayedSubmission,
  type Settlement,
} from "../lib/auth-relayed-submissions";
import { unconfirmedOutcome, useRelayedSubmission } from "../lib/use-relayed-submission";
import { routeTransaction, type TransactionRoute } from "../lib/auth-request-route";
import { relayedFacts } from "../lib/auth-relay-facts";
import { notifyTip } from "../lib/auth-tip-forward";
import { fetchCreatorPlace, fetchTokenMetadata, transferReview, type TransferReview } from "../lib/auth-transfer";
import { TransferConfirmCard, TransferOutcome } from "../lib/auth-transfer-views";
import { creditsReview, fetchCollectionItem, type CreditsReview } from "../lib/auth-credits-review";
import { fetchAuthorizedCharge, readManaUsdRate } from "../lib/auth-credits-pricing";
import { checkCreditsMetaTransaction } from "../lib/auth-credits-purchase";
import { CreditsPurchaseCard, CreditsPurchaseOutcome } from "../lib/auth-credits-views";
import { escapeUnreadableTypedDataText, truncateForDisplay } from "../lib/auth-typed-data-escape";

import type { Route } from "./+types/auth.requests.$id";

export function meta(_args: Route.MetaArgs) {
  return [{ title: "Approve sign-in request \u{2014} Decentraland" }];
}

export function headers(): Record<string, string> {
  return { "Cache-Control": "no-store", ...NO_FRAMES };
}

const ID_RE = /^[0-9a-fA-F-]{30,80}$/;
const NO_STORE = { headers: { "cache-control": "no-store" } };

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

const REQUEST_CHANGED = "The request changed before it was signed. Reopen the link.";
const EXPIRED_BEFORE_SIGNED = "This request expired before it was signed.";
const ACCOUNT_CHANGED = "Your wallet switched accounts before signing. Switch back, then reopen this link.";

const SUBMISSION_NOT_RECORDED =
  "This browser couldn't hold the transaction for this page alone or keep a record of it, so nothing was sent. Try again from an up-to-date browser that allows this site to store data.";

// What a page shows when another page of this browser held the request's lock, without recording anything, for longer
// than a claim waits: nothing of this page's went out, and the reader can try again.
const SIGNATURE_NOT_SENT_BUSY =
  "Another tab of this browser was busy with this request, so your signature wasn't sent and nothing went out. Approve it again.";

/** An account of an address's length, to size a claim record before the request's own account is known. */
const ANY_ACCOUNT = `0x${"0".repeat(40)}`;

// What a page shows for a relayed request in a browser without Web Locks, or whose storage takes no claim record, before
// any wallet or pairing prompt: nothing there can keep the approval to one tab (auth-relayed-submissions.ts), so it
// isn't approved from there.
const RELAYED_NEEDS_LOCKS =
  "This browser can't keep this approval to a single tab, so nothing was signed or sent, and the app wasn't told. The request stays open until it expires; to approve it, try again from an up-to-date browser that allows this site to store data.";

/** Another page, or an earlier attempt, submitted this request's relayed call: this one sends nothing. */
class SubmissionTaken extends Error {}

/** The wallet gave its signature after the request expired: the call isn't sent, and the request shows as expired. */
class SignedAfterExpiry extends Error {}

/**
 * Checked again right before the signature, the request's call was already with the node's relay, from another device:
 * nothing is signed, and that call is shown instead.
 */
class RelayedElsewhere extends Error {
  constructor(readonly relay: RelayView) {
    super("This request's transaction is already being sent from another device.");
  }
}

/** The request was answered, expired or couldn't be looked up when it was checked again, right before the signature. */
class RequestNotPending extends Error {
  constructor(readonly status: Exclude<LoadResult, { kind: "ok" }>) {
    super(status.kind === "error" ? status.message : `The request is ${status.kind}.`);
  }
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
  // The node's relay is sending a call another device posted for the request: it is followed until it settles.
  | "relaying_elsewhere"
  // That call was still being sent when the page stopped following it: checked again on request.
  | "still_relaying_elsewhere"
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

  // Where the request's answer moves the page: a phase, and the error shown with it when there is one.
  const onPhase = useCallback((next: Phase, nextError?: string) => {
    if (nextError !== undefined) setError(nextError);
    setPhase(next);
  }, []);

  // How the request's answer goes (use-relayed-submission.ts): its owner in this document, a request another page of
  // this browser answered, an answer that sends nothing, and telling the app (again) what a wallet answered.
  const {
    delivery,
    markDelivering,
    markDeliveryFailed,
    own,
    followSubmission,
    followRelay,
    answerRequest,
    keepDirectAnswer,
    deliverDirectAnswer,
    onFollowSubmission,
  } = useRelayedSubmission({
    id: loaded.id,
    authApi,
    request,
    route,
    mountedRef,
    onPhase,
    onLookAgain,
  });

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
        case "relayed":
          // The node's relay took a call for this request: nothing is offered to sign, and its outcome is the node's to
          // tell the app.
          void followRelay(outcome.relay);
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
  }, [framed, loaded.id, loaded.valid, authApi, rpc, relayChainId, attempt, followSubmission, followRelay]);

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
          // Paired for the signature the wallet is asked for (a relayed call's is its MetaTransaction), on the chain it
          // signs for (walletConnectApprovalChain).
          const pairMethod = relayed ? "eth_signTypedData_v4" : request.method;
          const chainId = walletConnectApprovalChain({
            method: request.method,
            params: request.params,
            relayedChainId: relayed ? relayed.contract.chainId : null,
            purchaseChainId,
          });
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
                  // Named to the node's relay, which claims the request for this call before sending it: of the
                  // posts for one request, from any device, at most one is sent.
                  requestId: loaded.id,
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
                    // The app already read an outcome, and the node still shows a relayed call for it: that call is shown.
                    if (status.kind === "fulfilled" && status.relay) throw new RelayedElsewhere(status.relay);
                    if (status.kind !== "ok") throw new RequestNotPending(status);
                    // Another device's call for it is already with the node's relay: nothing is signed here.
                    if (status.request.relay) throw new RelayedElsewhere(status.request.relay);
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
          if (!submission.owner) keepDirectAnswer({ sender, result });
          markDelivering();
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
            if (!submission.owner) markDeliveryFailed();
            return;
          }
          // The relay wraps what went wrong in a MetaTransactionError; the wallet's own error, when there was one, is its
          // cause, and carries the code the app is told.
          const cause = err instanceof MetaTransactionError && err.cause !== undefined ? err.cause : err;
          const owner = submission.owner;
          if (owner && err instanceof MetaTransactionError && err.code === RELAY_IN_FLIGHT) {
            // The node's relay holds the request for another device's call, still being sent: this one was not sent, and
            // the request's outcome is the node's to tell the app. This page lets go of its claim without recording or
            // telling anything, and follows that call at the node; a deadline leaves it to Check again, never to an
            // outcome.
            owner.abandon();
            void followRelay({ state: "in_flight" });
            return;
          }
          // Only the relay's explicit refusal (`not_sent`) proves this call wasn't sent: the same code on an answer without
          // it may come from anywhere, and stays indeterminate below.
          if (owner && err instanceof RelayRefusedError && err.code === REQUEST_ANSWERED) {
            // The request was answered without a relayed call (declined on another device, say): this call was not sent,
            // and the request's answer isn't this page's to give.
            owner.abandon("answered");
            if (mountedRef.current) setPhase("fulfilled");
            return;
          }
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
          // Another device's call for the request reached the node's relay first: nothing was signed here, and that call
          // is shown instead.
          if (cause instanceof RelayedElsewhere) {
            void followRelay(cause.relay);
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
    keepDirectAnswer,
    deliverDirectAnswer,
    markDelivering,
    markDeliveryFailed,
    followSubmission,
    followRelay,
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
        const referrer = readStoredReferrer();
        // Not awaited: it never throws, and the app opens after a countdown.
        if (referrer) void attributeInvitedSignIn(current, referrer);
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
      <div className={styles.card}>
        <p className={styles.text}>Loading the sign-in request&#x2026;</p>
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
            <span className={`${styles.chip} ${styles.chipMessage}`}>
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
          <TerminalAction onClick={onLookAgain}>Try again</TerminalAction>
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
          <TerminalAction onClick={onRetryClientLogin}>Try again</TerminalAction>
        }
      >
        Something went wrong handing your sign-in to the app.
        {error ? (
          <>
            <br />
            <span className={styles.errorText} role="alert">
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
      <div className={styles.card}>
        <h2 className={styles.title}>{`Sign in to ${loaded.target.appName}`}</h2>
        <p className={styles.text}>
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
        <span className={styles.chip}>{shorten(expectedAccount ?? request?.sender ?? "")}</span>. Switch to
        that account in your wallet, then reopen this link.
      </Terminal>
    );
  }

  if (credits && (phase === "denied" || phase === "done")) {
    return (
      <>
        <CreditsPurchaseOutcome review={credits} outcome={phase === "done" ? "signed" : "cancelled"} delivery={delivery} />
        {phase === "done" && delivery === "failed" ? (
          <div className={styles.card}>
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
          <div className={styles.card}>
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

  if (phase === "relaying_elsewhere") {
    const what = transfer?.kind === "tip" ? "This tip" : transfer?.kind === "gift" ? "This gift" : "This request";
    return (
      <Terminal title={`${what} is being sent from another device`}>
        It was approved on another device, and Decentraland is sending it now. This page shows what became of it as soon as
        Decentraland knows. Nothing more needs approving.
      </Terminal>
    );
  }

  if (phase === "still_relaying_elsewhere") {
    const what = transfer?.kind === "tip" ? "This tip" : transfer?.kind === "gift" ? "This gift" : "This request";
    return (
      <Terminal title={`${what} is still being sent`} action={<CheckAgain onCheck={onFollowSubmission} />}>
        It was approved on another device, and Decentraland hasn&#x2019;t said yet whether it went out. Check again in a
        moment. Nothing more needs approving.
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
