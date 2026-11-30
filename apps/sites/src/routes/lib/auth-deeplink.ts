import { isIdentityExpired } from "@/data/lib/auth/expiry";
import type { SignInKind } from "@/data/lib/auth/signin-kind";
import type { AuthIdentity } from "@/data/lib/auth/types";
import { loginPath } from "@/features/auth/login/redirect";

const FLOW_PARAM = "flow";
const DEEP_LINK_FLOW_VALUE = "deeplink";
const BRIDGE_ONLY_PARAM = "bridgeOnly";
const AUTH_REQUEST_ID_PARAM = "authRequestId";
const TARGET_CONFIG_PARAM = "targetConfigId";
const EXPLORER_DEEP_LINK = "decentraland://";

/**
 * The desktop app a deep-link sign-in hands back to, picked by `targetConfigId`.
 * `holdsVerifier`: the app derives its request id from a verifier it presents
 * when it fetches the identity.
 */
export type DeepLinkTarget = { appName: string; deepLink: string; holdsVerifier: boolean };

const EXPLORER_TARGET: DeepLinkTarget = {
  appName: "Decentraland",
  deepLink: EXPLORER_DEEP_LINK,
  holdsVerifier: false,
};

const DEEP_LINK_TARGETS: Record<string, DeepLinkTarget> = {
  "creator-hub": { appName: "Creator Hub", deepLink: "dcl-creator-hub://", holdsVerifier: true },
};

export function getDeepLinkTarget(params: URLSearchParams): DeepLinkTarget {
  const id = (params.get(TARGET_CONFIG_PARAM) ?? "").toLowerCase();
  return Object.hasOwn(DEEP_LINK_TARGETS, id) ? DEEP_LINK_TARGETS[id] : EXPLORER_TARGET;
}

/**
 * The request id a deep-link identity is bound to: only for an app that holds
 * the verifier, since the server then refuses any pickup without it.
 */
export function identityBindingFor(loaded: {
  id: string;
  deepLinkIdValid: boolean;
  target: DeepLinkTarget;
}): string | undefined {
  return loaded.deepLinkIdValid && loaded.target.holdsVerifier ? loaded.id : undefined;
}

const UUID_V4_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export function isValidUuidV4(value: string): boolean {
  return UUID_V4_RE.test(value);
}

export function isDeepLinkFlowEnabled(params: URLSearchParams): boolean {
  return (params.get(FLOW_PARAM) ?? "").toLowerCase() === DEEP_LINK_FLOW_VALUE;
}

export function isBridgeOnlyEnabled(params: URLSearchParams): boolean {
  if (!params.has(BRIDGE_ONLY_PARAM)) return false;
  const value = (params.get(BRIDGE_ONLY_PARAM) ?? "").toLowerCase();
  return value === "" || value === "true";
}

export function getAuthRequestId(params: URLSearchParams): string | null {
  return params.get(AUTH_REQUEST_ID_PARAM);
}

export function startsRequestRecovery(loaded: { isDeepLink: boolean; valid: boolean }): boolean {
  return !loaded.isDeepLink && loaded.valid;
}

/**
 * The `dclenv` a deep link carries for the site serving it, as upstream adds one outside production (development is
 * `zone`): `zone` on decentraland.zone, none anywhere else. An app reads it as the domain to use from then on (Bevy maps
 * `org` and `zone` to a base domain and refuses any other value), so dcl.dev, whose Explorer resolves its services from
 * its own base domain, and decentraland.org, which is production, send none.
 */
export function dclEnvForHost(host: string): string | null {
  const name = host.toLowerCase().replace(/:\d+$/, "");
  return name === "decentraland.zone" || name.endsWith(".decentraland.zone") ? "zone" : null;
}

function currentHost(): string {
  return typeof window === "undefined" ? "" : window.location.host;
}

function getDeeplinkQueryParams(
  bridgeOnly?: boolean,
  authRequestId?: string | null,
  host: string = currentHost(),
): URLSearchParams {
  const params = new URLSearchParams();
  const env = dclEnvForHost(host);
  if (env) params.set("dclenv", env);
  if (bridgeOnly) params.set("bridgeOnly", "true");
  if (authRequestId) params.set("authRequestId", authRequestId);
  return params;
}

export function getExplorerDeeplink(
  deepLink?: string,
  bridgeOnly?: boolean,
  authRequestId?: string | null,
  host?: string,
): string {
  const base = deepLink || EXPLORER_DEEP_LINK;
  const query = getDeeplinkQueryParams(bridgeOnly, authRequestId, host).toString();
  return query ? `${base}?${query}` : base;
}

export function getSigninDeeplink(
  deepLink: string | undefined,
  identityId: string,
  bridgeOnly?: boolean,
  authRequestId?: string | null,
  host?: string,
): string {
  const params = new URLSearchParams({ signin: identityId });
  getDeeplinkQueryParams(bridgeOnly, authRequestId, host).forEach((value, key) =>
    params.set(key, value),
  );
  return `${deepLink || EXPLORER_DEEP_LINK}open?${params.toString()}`;
}

/**
 * Where the browser reaches the sign-in relay: the site's own `/auth-api`, which the gateway serves on every host it
 * fronts, so no `auth-api.<host>` name has to exist (dcl.dev has none) and no cross-origin request is made. The relay
 * verifies a signed post over that public path (`/auth-api/identities`). `AUTH_API_URL` overrides it.
 */
export function authApiUrlFor(_host: string): string {
  return "/auth-api";
}

export function resolveAuthApiUrl(configured: string | undefined, host: string): string {
  const explicit = (configured ?? "").trim().replace(/\/+$/, "");
  return explicit || authApiUrlFor(host);
}

function isMobileUserAgent(userAgent: string): boolean {
  return /Android|webOS|iPhone|iPad|iPod|BlackBerry|IEMobile|Opera Mini/i.test(userAgent);
}

const DEEPLINK_DETECTION_TIMEOUT = 5000;

export function launchDeepLink(url: string): Promise<boolean> {
  return new Promise((resolve) => {
    if (isMobileUserAgent(navigator.userAgent)) {
      window.location.href = url;
      resolve(true);
      return;
    }

    const iframe = document.createElement("iframe");
    iframe.setAttribute("style", "display: none");
    iframe.src = url;

    let settled = false;
    let timeoutId: ReturnType<typeof setTimeout> | undefined;

    const cleanup = () => {
      window.removeEventListener("blur", handleAppLaunch);
      window.removeEventListener("pagehide", handleAppLaunch);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
      if (timeoutId !== undefined) clearTimeout(timeoutId);
      iframe.remove();
    };

    const settle = (wasLaunched: boolean) => {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(wasLaunched);
    };

    const handleAppLaunch = () => settle(true);
    const handleVisibilityChange = () => {
      if (document.visibilityState === "hidden") settle(true);
    };

    window.addEventListener("blur", handleAppLaunch);
    window.addEventListener("pagehide", handleAppLaunch);
    document.addEventListener("visibilitychange", handleVisibilityChange);

    timeoutId = setTimeout(() => settle(false), DEEPLINK_DETECTION_TIMEOUT);
    document.body.appendChild(iframe);
  });
}

// The `loginMethod` an app asks for, by the kind of account it signs in. Anything else asks for nothing in particular.
const WALLET_LOGIN_METHODS = new Set(["metamask", "coinbase", "rabby", "wallet-connect", "fortmatic"]);
const MANAGED_LOGIN_METHODS = new Set(["email", "google", "apple", "discord", "x"]);

/**
 * An app's `loginMethod` as the sign-in page names its options. The Unity Explorer sends upper case (`METAMASK`), and
 * the mobile app `walletconnect` / `wallet_connect` and `twitter`.
 */
export function normalizeLoginMethod(value: string): string {
  const method = value.trim().toLowerCase().replace(/_/g, "-");
  if (method === "walletconnect") return "wallet-connect";
  if (method === "twitter") return "x";
  return method;
}

/**
 * Whether this browser's session was signed in some other way than the app asked for: a managed account (email or a
 * social provider) when it asked for a wallet, or a wallet when it asked for email or a social provider. As upstream's
 * page does, such a session is not handed over. An unrecorded kind, or no method, is never a mismatch.
 */
export function isSessionMismatch(kind: SignInKind | null, loginMethod: string): boolean {
  const method = normalizeLoginMethod(loginMethod);
  if (kind === "managed") return WALLET_LOGIN_METHODS.has(method);
  if (kind === "web3") return MANAGED_LOGIN_METHODS.has(method);
  return false;
}

/**
 * The least a handed-over session must have left. The Explorer does not reuse a stored sign-in with a day or less left
 * at its next start, so a session closer to its end would have the player sign in again almost at once.
 */
export const MIN_HANDOFF_LIFETIME_MS = 24 * 60 * 60 * 1000;

export type DeepLinkSessionStep =
  // No live session: the visitor signs in, with nothing to sign out.
  | { kind: "sign_in" }
  // A session that ends within a day: never handed over. The visitor chooses to sign in again.
  | { kind: "renew"; identity: AuthIdentity }
  // A session to hand over once the visitor confirms. `requestedMethod`: the app's `loginMethod` when the session was
  // signed in another way (a managed account asked for a wallet, or the reverse), so the visitor can switch to it.
  | { kind: "continue"; identity: AuthIdentity; requestedMethod: string | null };

/**
 * What a deep-link sign-in offers with this browser's session. Only a visitor without a live session is sent anywhere
 * on their own: the link decides nothing about a signed-in visitor, who confirms the handover, switches to the app's
 * method or signs in again, so opening a link never signs anyone out.
 */
export function deepLinkSessionStep(
  identity: AuthIdentity | null,
  kind: SignInKind | null,
  loginMethod: string,
  now: number = Date.now(),
): DeepLinkSessionStep {
  if (!identity || isIdentityExpired(identity, now)) return { kind: "sign_in" };
  if (isIdentityExpired(identity, now + MIN_HANDOFF_LIFETIME_MS)) return { kind: "renew", identity };
  const requestedMethod = isSessionMismatch(kind, loginMethod) ? normalizeLoginMethod(loginMethod) : null;
  return { kind: "continue", identity, requestedMethod };
}

/** Whether two sessions are the same handover: same account, same delegated key, same expiration. */
export function isSameHandoff(a: AuthIdentity, b: AuthIdentity): boolean {
  return (
    a.signer.toLowerCase() === b.signer.toLowerCase() &&
    a.ephemeral.address.toLowerCase() === b.ephemeral.address.toLowerCase() &&
    a.expiration === b.expiration
  );
}

/** The sign-in page for a deep-link visitor: it comes back to `returnTo` and starts the app's chosen method. */
export function deepLinkLoginPath(returnTo: string, loginMethod: string): string {
  const path = loginPath(returnTo);
  const method = normalizeLoginMethod(loginMethod);
  return method ? `${path}&loginMethod=${encodeURIComponent(method)}` : path;
}

type IdentityHandoffOutcome = { kind: "ok"; identityId: string } | { kind: "post_error"; message: string };

function messageOf(err: unknown, fallback: string): string {
  const message = (err as { message?: unknown } | null)?.message;
  return typeof message === "string" && message ? message : fallback;
}

/** Posts the session's identity for the app to pick up; a failure keeps nothing, so Try again posts it once more. */
export async function handOffIdentity(
  identity: AuthIdentity,
  postIdentity: (identity: AuthIdentity) => Promise<{ identityId: string }>,
): Promise<IdentityHandoffOutcome> {
  try {
    const { identityId } = await postIdentity(identity);
    return { kind: "ok", identityId };
  } catch (err) {
    return { kind: "post_error", message: messageOf(err, "Unknown error") };
  }
}
