// from: auth@e081cc6:src/components/Pages/MobileAuthPage/testAuth.ts, src/modules/config/env/*.json (MOBILE_BFF_URL,
//       TEST_AUTH_EMAIL_DOMAIN)
// decentraland/auth is Apache-2.0.
// The mobile app's test accounts (store review, QA): an email at the test domain gets its code from the mobile BFF,
// which answers the code with a ready identity, instead of from thirdweb. A BFF that refuses the address (403) leaves it
// to the usual email sign-in.

import type { AuthIdentity, AuthLink } from "@/data/lib/auth/types";

export type TestAuthConfig = { emailDomain: string; bffUrl: string };

/** How long a BFF call may take before the email button or the code modal stops waiting for it. */
const BFF_TIMEOUT_MS = 15_000;

function bffDeadline(): AbortSignal | undefined {
  return typeof AbortSignal !== "undefined" && typeof AbortSignal.timeout === "function"
    ? AbortSignal.timeout(BFF_TIMEOUT_MS)
    : undefined;
}

export function isTestAuthEmail(email: string, config: TestAuthConfig | null): boolean {
  return !!config?.emailDomain && email.trim().toLowerCase().endsWith(`@${config.emailDomain.toLowerCase()}`);
}

/** Asks the BFF for a code: true when it sent one, false when it refuses this address (403). */
export async function sendTestAuthCode(email: string, config: TestAuthConfig): Promise<boolean> {
  const res = await fetch(`${config.bffUrl}/test-auth/send-code`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: email.trim() }),
    signal: bffDeadline(),
  });
  if (res.status === 403) {
    void res.body?.cancel().catch(() => {});
    return false;
  }
  if (!res.ok) {
    const body = (await res.json().catch(() => null)) as { error?: unknown } | null;
    throw new Error(typeof body?.error === "string" && body.error ? body.error : "Failed to send test auth code");
  }
  void res.body?.cancel().catch(() => {});
  return true;
}

const HEX_ADDRESS = /^0x[0-9a-fA-F]{40}$/;
const HEX_KEY = /^0x[0-9a-fA-F]{64}$/;

/**
 * The BFF's identity (the stored shape, `ephemeralIdentity`) as this site's, or null when it isn't one: for the address
 * it names, delegating to the ephemeral key it carries, and not yet expired. Its signatures are the auth server's to
 * check when it is posted.
 */
export function identityFromTestAuth(data: unknown, now: number = Date.now()): AuthIdentity | null {
  const d = data as {
    identity?: { ephemeralIdentity?: { address?: unknown; privateKey?: unknown }; expiration?: unknown; authChain?: unknown };
    address?: unknown;
  } | null;
  const identity = d?.identity;
  const ephemeral = identity?.ephemeralIdentity;
  const chain = identity?.authChain;
  const signer = typeof d?.address === "string" ? d.address.toLowerCase() : null;
  if (
    !signer ||
    !HEX_ADDRESS.test(signer) ||
    typeof ephemeral?.address !== "string" ||
    !HEX_ADDRESS.test(ephemeral.address) ||
    typeof ephemeral.privateKey !== "string" ||
    !HEX_KEY.test(ephemeral.privateKey) ||
    typeof identity?.expiration !== "string" ||
    !(Date.parse(identity.expiration) > now) ||
    !Array.isArray(chain) ||
    chain.length < 2 ||
    typeof (chain[0] as AuthLink | undefined)?.payload !== "string" ||
    (chain[0] as AuthLink).payload.toLowerCase() !== signer ||
    typeof (chain[chain.length - 1] as AuthLink | undefined)?.payload !== "string" ||
    !(chain[chain.length - 1] as AuthLink).payload.toLowerCase().includes(ephemeral.address.toLowerCase())
  ) {
    return null;
  }
  return {
    signer,
    ephemeral: { address: ephemeral.address, privateKey: ephemeral.privateKey as `0x${string}` },
    expiration: new Date(Date.parse(identity.expiration)).toISOString(),
    authChain: chain as AuthLink[],
  };
}

/** Answers the BFF's code: the identity it signed for the test account. */
export async function verifyTestAuthCode(email: string, code: string, config: TestAuthConfig): Promise<AuthIdentity> {
  const res = await fetch(`${config.bffUrl}/test-auth/verify-code`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ email: email.trim(), code }),
    signal: bffDeadline(),
  });
  const body = (await res.json().catch(() => null)) as { error?: unknown; data?: unknown } | null;
  if (!res.ok) {
    throw new Error(typeof body?.error === "string" && body.error ? body.error : "Failed to verify test auth code");
  }
  const identity = identityFromTestAuth(body?.data);
  if (!identity) throw new Error("The test sign-in returned no usable identity.");
  return identity;
}
