import { createShopApi, type ShopApiMode } from "@shop/api/client";
import { ENDPOINTS, type Endpoint } from "@shop/api/endpoints";
import { shopApiMode } from "@web-core/auth/shopRequest";
import { z } from "zod";

import type { AuthIdentity } from "../auth/types";
import { CatalystError, postJSON, signedGetJSON } from "../catalyst/client";

const CreditsStatusSchema = z.object({
  status: z.enum(["enrolled", "opted_out", "not_registered"]),
  optedOutAt: z.string().nullable(),
});
const CreditsStatusEnvelopeSchema = z.object({ data: CreditsStatusSchema });

export type CreditsStatus = z.infer<typeof CreditsStatusSchema>;

export const NOT_REGISTERED: CreditsStatus = { status: "not_registered", optedOutAt: null };

type CreditsOptions = { signal?: AbortSignal; mode?: ShopApiMode };

/**
 * The path the node serves `endpoint` at: under `/shop-api`, or its legacy alias in legacy mode. The Shop API's endpoint
 * table owns that mapping; only the path is taken from it, and the caller signs the request.
 */
export function shopEndpointPath(endpoint: Endpoint, params: Record<string, string>, mode: ShopApiMode = shopApiMode()): string {
  const paths = createShopApi({
    base: "",
    mode,
    transport: () => Promise.reject(new Error("Shop API paths are resolved, not requested, here")),
  });
  return paths.path(endpoint, params);
}

/** The credits user routes, for the signed-in account. */
function creditsPath(endpoint: Endpoint, identity: AuthIdentity, mode: ShopApiMode = shopApiMode()) {
  return shopEndpointPath(endpoint, { address: identity.signer.toLowerCase() }, mode);
}

const isNotFound = (error: unknown) => error instanceof CatalystError && error.status === 404;
const isAlreadyUnregistered = (error: unknown) =>
  error instanceof CatalystError && error.serverMessage && error.message === ALREADY_UNREGISTERED;

/** A wallet the credits program has never seen answers 404, which is "not registered", not an error. */
export async function fetchCreditsStatus(
  identity: AuthIdentity,
  opts: CreditsOptions = {},
): Promise<CreditsStatus> {
  const path = creditsPath(ENDPOINTS.userStatus, identity, opts.mode);
  try {
    const raw = await signedGetJSON<unknown>(path, { identity, signal: opts.signal });
    return CreditsStatusEnvelopeSchema.parse(raw).data;
  } catch (error) {
    if (isNotFound(error)) return NOT_REGISTERED;
    throw error;
  }
}

const ALREADY_UNREGISTERED = "User already unregistered";

/**
 * Leaves the credits program. A wallet that was never registered (404) or already left, for
 * example from another tab (400 `User already unregistered`), is already out, so both succeed.
 */
export async function optOutOfCredits(identity: AuthIdentity, opts: CreditsOptions = {}): Promise<void> {
  const path = creditsPath(ENDPOINTS.unregisterUser, identity, opts.mode);
  try {
    await postJSON<unknown>(path, undefined, { identity, method: "DELETE", signal: opts.signal });
  } catch (error) {
    if (isNotFound(error) || isAlreadyUnregistered(error)) return;
    throw error;
  }
}

const CLAIMED_THIS_WEEK = "Cannot unregister with credits claimed this week";

/** The opt-out's refusal, worded for the page; the server's own text is never shown. */
export function optOutFailureMessage(error: unknown): string {
  if (error instanceof CatalystError && error.serverMessage && error.message === CLAIMED_THIS_WEEK) {
    return "You can't leave this week because you've already claimed credits. Please try again next week.";
  }
  return "Couldn't leave the program right now. Please try again.";
}
