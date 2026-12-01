// from: auth@e081cc6:src/components/Pages/MobileAuthPage/MobileAuthPage.tsx (the query, the three-month identity),
//       src/components/Pages/MobileAuthPage/utils.ts (parseConnectionOptionType), src/shared/mobile.ts (u and s),
//       src/components/Pages/LoginPage/utils.ts (the mobile customData Magic carries)
// decentraland/auth is Apache-2.0.
// The mobile app's sign-in. The app opens /auth/mobile in the phone's browser with the request it waits on
// (`authRequestId`), the provider the player picked there and the app's own user and session ids (`u`, `s`). The page
// signs the player in with any method, posts a three-month identity for the app and opens
// `decentraland://open?signin=<identityId>&authRequestId=…`, which the app follows to pick it up.

import { requestedOption, type ConnectionOption } from "../login/options";

// The app mints the request id as a UUID v4 and the auth server refuses anything else (routes' auth-deeplink checks the
// same for the desktop handoff; features can't import it).
const UUID_V4_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

function isValidUuidV4(value: string): boolean {
  return UUID_V4_RE.test(value);
}

/** How long the identity handed to the mobile app lasts: three months, as upstream's mobile sign-in signs it. */
export const MOBILE_IDENTITY_MS = 3 * 30 * 24 * 60 * 60 * 1000;

/** What the app's link says, and what has to survive a social sign-in's trip through the provider. */
export type MobileSignIn = {
  /** The request the app waits on: a UUID v4, kept exactly as received (the app may compare it byte for byte). */
  authRequestId: string | null;
  /** The app's user and session ids, for the sign-in's reports. */
  userId: string | null;
  sessionId: string | null;
};

/** The providers the app may name, as the sign-in page names its options. Email has its own code flow: never started. */
const MOBILE_PROVIDERS: readonly ConnectionOption[] = ["google", "apple", "discord", "x", "metamask", "wallet-connect"];

/** The app's `provider` as a sign-in option to start: `twitter` is X, `walletconnect` / `wallet_connect` WalletConnect. */
export function mobileProvider(value: string | null): ConnectionOption | null {
  if (!value) return null;
  const normalized = value.trim().toLowerCase().replace(/_/g, "-");
  const option = requestedOption(normalized === "twitter" ? "x" : normalized === "walletconnect" ? "wallet-connect" : normalized);
  return option && MOBILE_PROVIDERS.includes(option) ? option : null;
}

// The app's ids are opaque, but a link sets them: anything longer than an id is not kept.
const MAX_APP_ID_LENGTH = 128;

function appId(value: unknown): string | null {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_APP_ID_LENGTH ? value : null;
}

/**
 * The app's link, read from /auth/mobile's query, or null when it names a request id that isn't one (empty, or not a
 * UUID v4): that link is damaged, and signing it in unbound would hand out a session anyone holding its pickup id could
 * take, so it is refused. Without a request id at all the sign-in completes unbound, as upstream does: older app
 * versions open the page without one and follow a bare `open?signin=` link back.
 */
export function mobileSignInFrom(params: URLSearchParams): MobileSignIn | null {
  const id = params.get("authRequestId");
  if (id !== null && !isValidUuidV4(id)) return null;
  return {
    authRequestId: id,
    userId: appId(params.get("u")),
    sessionId: appId(params.get("s")),
  };
}

/** The Magic customData fields of a mobile sign-in, under upstream's names. */
export type MobileCustomData = {
  isMobileFlow: true;
  authRequestId: string | null;
  mobileUserId: string | null;
  mobileSessionId: string | null;
};

export function mobileCustomData(signIn: MobileSignIn): MobileCustomData {
  return {
    isMobileFlow: true,
    authRequestId: signIn.authRequestId,
    mobileUserId: signIn.userId,
    mobileSessionId: signIn.sessionId,
  };
}

/**
 * The mobile sign-in a Magic return carries: null for the website's own, and "malformed" when it names a request id
 * that isn't a UUID v4 (refused, as on /auth/mobile). An absent one (null) is the unbound legacy sign-in.
 */
export function mobileSignInFromCustomData(data: unknown): MobileSignIn | "malformed" | null {
  if (!data || typeof data !== "object" || (data as { isMobileFlow?: unknown }).isMobileFlow !== true) return null;
  const { authRequestId, mobileUserId, mobileSessionId } = data as Record<string, unknown>;
  if (authRequestId !== null && authRequestId !== undefined && !(typeof authRequestId === "string" && isValidUuidV4(authRequestId))) {
    return "malformed";
  }
  return {
    authRequestId: typeof authRequestId === "string" ? authRequestId : null,
    userId: appId(mobileUserId),
    sessionId: appId(mobileSessionId),
  };
}

/** What a page says when the app's link names a request id that isn't one. */
export const MALFORMED_MOBILE_LINK = "This sign-in link is damaged. Start the sign-in again from the Decentraland app.";

/** /auth/mobile again, for the same request: where a cancelled or failed social sign-in goes back to. */
export function mobilePath(signIn: MobileSignIn): string {
  const params = new URLSearchParams();
  if (signIn.authRequestId) params.set("authRequestId", signIn.authRequestId);
  if (signIn.userId) params.set("u", signIn.userId);
  if (signIn.sessionId) params.set("s", signIn.sessionId);
  const query = params.toString();
  return query ? `/auth/mobile?${query}` : "/auth/mobile";
}
