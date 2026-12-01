import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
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
import {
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
import { relayReviewedCall } from "../lib/auth-request-relay";
import { routeTransaction, type TransactionRoute } from "../lib/auth-request-route";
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
  | "deeplink_checking"
  | "deeplink_redirecting"
  | "deeplink_ready"
  | "deeplink_signing"
  | "continue_in_app"
  | "client_login_error"
  | "lookup_unavailable";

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
            authApi.postOutcome(id, body).then((res) => ({ ok: res.ok })),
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
          setRoute(outcome.route);
          setRequest(outcome.request);
          setMustValidate(outcome.needsValidation);
          setUnverifiable(outcome.unverifiable);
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
  }, [framed, loaded.id, loaded.valid, authApi, rpc, relayChainId, attempt]);

  // Nothing was answered while the contract couldn't be checked: the request is looked up and reviewed again.
  const onLookAgain = useCallback(() => {
    startedRef.current = false;
    setPhase("loading");
    setAttempt((n) => n + 1);
  }, []);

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

  const onApprove = useCallback(async () => {
    if (!request) return;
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
      setPhase("signing");

      // An email or social account signs here, with the site's session; any other account in a browser wallet.
      const signer = approvalSignerFor(request.sender ?? null, sessionFacts());
      if (signer.kind !== "browser" && previewIncomplete(request)) {
        await authApi.reportOutcome(loaded.id, {
          sender: signer.account,
          error: { code: UNSUPPORTED_METHOD, message: TOO_LARGE_FOR_PAGE },
        });
        setError(TOO_LARGE_FOR_PAGE);
        setPhase("error");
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
      try {
        if (signer.kind === "browser") {
          const rdns = RDNS_BY_METHOD[loaded.loginMethod.toLowerCase()] ?? null;
          selectWallet(rdns);
          sender = (await getConnectedAddress()) ?? (await connectWallet());
          provider = walletProvider();
        } else {
          sender = signer.account;
          provider = await accountProvider(signer, beforeSign);
        }
      } catch (err) {
        setError((err as Error)?.message ?? "Couldn't connect your wallet.");
        setPhase("ready");
        return;
      }

      if (request.sender && !isSameAccount(request.sender, sender)) {
        setExpectedAccount(request.sender);
        setPhase("different_account");
        return;
      }

      const wallet = buildWalletRequest(request, sender);
      if (!wallet.ok) {
        await authApi.reportOutcome(loaded.id, {
          sender,
          error: rejectionOutcome(wallet.rejection),
        });
        setRejection(wallet.rejection);
        setPhase("unsupported");
        return;
      }

      if (mustValidate && (await authApi.validationRequirement(loaded.id)) === false) {
        setMustValidate(false);
      }

      if (signer.kind === "browser" && !isSameAccount(await getConnectedAddress().catch(() => null), sender)) {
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
      try {
        const result =
          route?.kind === "relayed"
            ? await relayReviewedCall(route, sender, {
                provider,
                rpc,
                // The relay reads the nonce and the account's code before it asks for the signature: the review, its
                // lifetime and the wallet's account are checked again at that moment. An account the page signs for
                // checks its own session in its provider.
                beforeSign: async () => {
                  if (!isReviewedRef.current) throw new WalletError(REQUEST_CHANGED, 4100);
                  if (expired()) throw new WalletError(EXPIRED_BEFORE_SIGNED, 4100);
                  if (signer.kind === "browser" && !isSameAccount(await getConnectedAddress().catch(() => null), sender)) {
                    throw new WalletError(ACCOUNT_CHANGED, 4100);
                  }
                },
              })
            : await provider.request(wallet.request);
        executed = true;
        setDelivery("delivering");
        setPhase("done");
        // The creator is told about a tip by the node, which only takes the tipper's own signature: the site's session,
        // when it is that account. Delivery can't change the tip, so it runs on its own.
        const session = getIdentity();
        if (transfer?.kind === "tip" && typeof result === "string" && session && isSameAccount(session.signer, sender)) {
          void notifyTip(session, result);
        }
        const res = await authApi.postOutcome(loaded.id, { sender, result });
        if (!res.ok) {
          const body = (await res.json().catch(() => null)) as { error?: string } | null;
          const message = body?.error ?? "";
          if (!/already been fulfilled|already has a response/.test(message)) {
            throw new Error(message || `The approval couldn't be recorded (${res.status}).`);
          }
        }
        setDelivery("delivered");
      } catch (err) {
        if (executed) {
          console.error("Error delivering the outcome of an executed wallet interaction", err);
          setDelivery("failed");
          return;
        }
        // The relay wraps what went wrong in a MetaTransactionError; the wallet's own error, when there was one, is its
        // cause, and carries the code the app is told.
        const cause = err instanceof MetaTransactionError && err.cause !== undefined ? err.cause : err;
        if (isUserRejection(cause)) {
          await authApi.reportOutcome(loaded.id, {
            sender,
            error: { code: RPC_USER_REJECTED, message: "Request rejected" },
          });
          setPhase("denied");
          return;
        }
        const message = (err as Error)?.message ?? "The wallet couldn't complete the request.";
        await authApi.reportOutcome(loaded.id, { sender, error: { code: failureCode(cause), message } });
        setError(message);
        setPhase("error");
      }
    });
  }, [
    request,
    route,
    transfer,
    credits,
    purchaseDeadline,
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
  ]);

  const onDeny = useCallback(async () => {
    if (!request) return;

    await runExclusive(isDenyingRef, async () => {
      setPhase("denied");
      const signer = approvalSignerFor(request.sender ?? null, sessionFacts());
      const connected = signer.kind === "browser" ? await getConnectedAddress().catch(() => null) : signer.account;
      const sender = denialSender(request, connected);
      if (sender) {
        await authApi
          .postOutcome(loaded.id, {
            sender,
            error: { code: RPC_USER_REJECTED, message: "Request rejected" },
          })
          .catch(() => null);
      }
    });
  }, [request, loaded.id, authApi]);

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
    return <CreditsPurchaseOutcome review={credits} outcome={phase === "done" ? "signed" : "cancelled"} delivery={delivery} />;
  }

  if (transfer && (phase === "denied" || phase === "done")) {
    return <TransferOutcome review={transfer} outcome={phase === "done" ? "sent" : "cancelled"} />;
  }

  if (phase === "denied") {
    return (
      <Terminal title="You declined the request">Nothing was signed or sent. You can close this tab.</Terminal>
    );
  }

  if (phase === "done") {
    return (
      <Terminal title="Approved">
        {"You're all set. Return to the app that asked for this. You can close this tab."}
      </Terminal>
    );
  }

  if (phase === "error") {
    return (
      <Terminal title="The request couldn't be completed">
        {error ?? "The wallet reported an error."}
      </Terminal>
    );
  }

  if (!request) return null;

  if (credits) {
    return (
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
    );
  }

  if (transfer) {
    return (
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
      relayed={route?.kind === "relayed" ? relayedFacts(route) : null}
      onApprove={onApprove}
      onDeny={onDeny}
    />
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

      <button style={button} onClick={onApprove} disabled={blocked || ackBlocked || tooLargeForPage}>
        {signsInPage
          ? isSigning
            ? "Signing\u{2026}"
            : "Approve"
          : isSigning
            ? "Waiting for your wallet\u{2026}"
            : "Approve in wallet"}
      </button>
      <button style={denyButton} onClick={onDeny} disabled={isSigning}>
        Deny
      </button>

      {!walletDetected && !signsInPage ? (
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

function isUserRejection(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const code = (err as { code?: number }).code;
  if (code === 4001 || code === -32003) return true;
  const message = (err as { message?: string }).message ?? "";
  return /user rejected|user denied|rejected the request/i.test(message);
}
