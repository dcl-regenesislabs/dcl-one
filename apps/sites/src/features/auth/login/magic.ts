// from: auth@e081cc6:src/components/Pages/LoginPage/utils.ts (connectToSocialProvider: Magic's OAuth redirect, with
//       the return target in its customData), src/shared/utils/magicSdk.ts (createMagicInstance),
//       src/components/Pages/CallbackPage/CallbackPage.tsx (getRedirectResult, the already-signed-in and
//       consumed-session cases), src/shared/locations.ts (parseStateCustomData), src/shared/connection/identity.ts
//       (a fresh session signed by the account; one month)
// decentraland/auth is Apache-2.0.
// Google, Apple, Discord and X sign in through Magic, as on decentraland.org, so an account is the same wallet on both
// sites. Magic's SDK is loaded only when a reader picks one of them, and only in the browser.

import { parseReferrer } from "@/core/lib/referrer";
import { createIdentityWith } from "@/data/lib/auth/identity";
import { recordSignIn } from "@/data/lib/auth/signin-kind";
import { magicClient, markMagicSession } from "@/data/lib/auth/magic-session";
import type { AuthIdentity } from "@/data/lib/auth/types";

import { SOCIAL_OPTIONS, type ConnectionOption } from "./options";
import { mobileCustomData, mobileSignInFromCustomData, type MobileSignIn } from "../mobile/mobile-flow";
import { MAGIC_USER_EMAIL_KEY, SESSION_MS, THIRDWEB_USER_EMAIL_KEY } from "./remember";

export { MAGIC_USER_EMAIL_KEY, rememberEmail, SESSION_MS, THIRDWEB_USER_EMAIL_KEY } from "./remember";

// The sign-in this tab started, also carried through the provider in Magic's state. /auth/callback finishes only a
// return that matches it, once: never a Magic session some earlier sign-in left behind.
const PENDING_RETURN = "dcl:auth:magic-return";

function newNonce(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function forget(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    // Blocked storage holds nothing to forget.
  }
}

/**
 * Ends any earlier Magic session, then hands the reader to the provider; Magic returns them to /auth/callback. A mobile
 * app's sign-in (`mobile`) rides along in the same customData, under upstream's names, so the callback hands its
 * identity to the app instead of keeping it here.
 */
export async function startMagicSignIn(
  apiKey: string,
  option: ConnectionOption,
  returnTo: string,
  mobile: MobileSignIn | null = null,
  referrer: string | null = null,
): Promise<void> {
  const client = await magicClient(apiKey);
  if (await client.user.isLoggedIn()) await client.user.logout();
  // A previous account's email must not follow this one into its profile setup.
  forget(MAGIC_USER_EMAIL_KEY);
  forget(THIRDWEB_USER_EMAIL_KEY);
  const nonce = newNonce();
  // Without session storage the return could not be matched, so it would be refused: say so now, not after the provider.
  sessionStorage.setItem(PENDING_RETURN, nonce);
  const validReferrer = parseReferrer(referrer);
  await client.oauth2.loginWithRedirect({
    provider: option === "x" ? "twitter" : option,
    redirectURI: `${window.location.origin}/auth/callback`,
    customData: JSON.stringify({
      redirectTo: returnTo,
      nonce,
      loginMethod: option,
      ...(validReferrer ? { referrer: validReferrer } : {}),
      ...(mobile ? mobileCustomData(mobile) : {}),
    }),
    // On a phone the provider asks which account, as upstream does: the app's session is for the one the player picks.
    ...(mobile ? { loginHint: "" } : {}),
  });
}

/** The customData Magic carried through the provider, from the callback's `state` (base64 JSON, then customData). */
function customData(
  state: string | null,
): { redirectTo?: unknown; nonce?: unknown; loginMethod?: unknown; referrer?: unknown } | null {
  if (!state) return null;
  try {
    const decoded = JSON.parse(atob(state)) as { customData?: unknown };
    return typeof decoded.customData === "string"
      ? (JSON.parse(decoded.customData) as { redirectTo?: unknown })
      : null;
  } catch {
    return null;
  }
}

/** The mobile app's sign-in a Magic return carries, "malformed" for a damaged one, or null for the website's own. */
export function mobileSignInFromState(state: string | null): MobileSignIn | "malformed" | null {
  return mobileSignInFromCustomData(customData(state));
}

/** The social method the sign-in was started with, as Magic carried it through the provider; null for any other value. */
export function socialMethodFromState(state: string | null): ConnectionOption | null {
  const method = customData(state)?.loginMethod;
  return SOCIAL_OPTIONS.find((option) => option === method) ?? null;
}

/** The return target Magic carried through the provider. */
export function returnFromState(state: string | null): string | null {
  const redirectTo = customData(state)?.redirectTo;
  return typeof redirectTo === "string" ? redirectTo : null;
}

/** Valid invite referrer carried through Magic's OAuth state. */
export function referrerFromState(state: string | null): string | null {
  const referrer = customData(state)?.referrer;
  return typeof referrer === "string" ? parseReferrer(referrer) : null;
}

/** Whether this return answers the sign-in this tab started; either way that sign-in is used up. */
export function claimMagicReturn(state: string | null): boolean {
  let pending: string | null = null;
  try {
    pending = sessionStorage.getItem(PENDING_RETURN);
    sessionStorage.removeItem(PENDING_RETURN);
  } catch {
    return false;
  }
  const nonce = customData(state)?.nonce;
  return pending !== null && typeof nonce === "string" && nonce === pending;
}

type MagicFailure = { code?: unknown };

/** The OAuth session was already used (the reader came back to the callback): not an error, just sign in again. */
export function isConsumedSession(err: unknown): boolean {
  return typeof err === "object" && err !== null && (err as MagicFailure).code === "MISSING_PKCE_METADATA";
}

function isAlreadySignedIn(err: unknown): boolean {
  return typeof err === "object" && err !== null && (err as MagicFailure).code === -32600;
}

function utf8ToHex(input: string): `0x${string}` {
  let hex = "0x";
  for (const byte of new TextEncoder().encode(input)) hex += byte.toString(16).padStart(2, "0");
  return hex as `0x${string}`;
}

/**
 * Finishes the provider's sign-in and signs a session with the account Magic holds for it: a month, unless told. With
 * `requireRedirectResult` (the mobile app's sign-in) only this return's own result counts: a Magic session some other
 * sign-in left meanwhile ("already signed in"), or a return with no OAuth result, is refused rather than handed to the
 * app.
 */
export async function finishMagicSignIn(
  apiKey: string,
  expirationMs: number = SESSION_MS,
  { requireRedirectResult = false }: { requireRedirectResult?: boolean } = {},
): Promise<AuthIdentity> {
  const client = await magicClient(apiKey);
  try {
    const result = await client.oauth2.getRedirectResult();
    // For the app, a return with no OAuth result of its own would sign whatever account Magic holds.
    if (requireRedirectResult && !result?.oauth) {
      throw new Error("The sign-in with your provider didn't complete. Please try again.");
    }
    const email = result?.oauth?.userInfo?.email;
    if (email) {
      try {
        localStorage.setItem(MAGIC_USER_EMAIL_KEY, email);
      } catch {
        // Only the profile setup's prefill needs it.
      }
    }
  } catch (err) {
    // Magic skips the OAuth check when its own session already exists; on the site that session is the one to use.
    if (requireRedirectResult || !isAlreadySignedIn(err)) throw err;
  }
  // Magic now holds a session, whether or not signing below succeeds: sign-out must end it
  // (data/lib/auth/magic-session.ts).
  markMagicSession();
  const accounts = (await client.rpcProvider.request({ method: "eth_accounts" })) as string[] | undefined;
  const signer = accounts?.[0]?.toLowerCase();
  if (!signer) throw new Error("Could not connect to your account. Please try again.");
  const identity = await createIdentityWith(
    signer,
    async (message) => {
      const signature = await client.rpcProvider.request({ method: "personal_sign", params: [utf8ToHex(message), signer] });
      if (typeof signature !== "string" || !signature.startsWith("0x")) throw new Error("The account returned no signature.");
      return signature;
    },
    { expirationMs },
  );
  recordSignIn(identity.signer, "managed");
  return identity;
}
