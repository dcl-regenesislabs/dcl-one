import {
  rejectionOutcome,
  unverifiableReason,
  validateAuthRequest,
  type AllowedMethod,
  type RequestRejection,
  type UnverifiableReason,
  namedSender,
} from "./auth-request-params";
import { ContractLookupUnavailable, RefusedDecentralandCall, type TransactionRoute } from "./auth-request-route";

export type RecoverResponse = {
  expiration: string;
  code: number;
  method: string;
  params?: unknown[];
  sender?: string;
  challenge?: string;
};

export type ReadyRequest = Omit<RecoverResponse, "method" | "params"> & {
  method: AllowedMethod;
  params: unknown[];
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function parseRecoverResponse(value: unknown): RecoverResponse | null {
  if (!isRecord(value)) return null;
  const { expiration, code, method, params, sender, challenge } = value;
  if (typeof expiration !== "string" || typeof code !== "number") return null;
  if (typeof method !== "string") return null;
  if (params !== undefined && !Array.isArray(params)) return null;
  if (sender !== undefined && typeof sender !== "string") return null;
  if (challenge !== undefined && typeof challenge !== "string") return null;
  return { expiration, code, method, params, sender, challenge };
}

export function isRequestExpired(expiration: string, now: number = Date.now()): boolean {
  const expiresAt = Date.parse(expiration);
  return Number.isFinite(expiresAt) && expiresAt <= now;
}

export type LoadResult =
  | { kind: "ok"; request: RecoverResponse }
  | { kind: "not_found" }
  | { kind: "expired" }
  | { kind: "fulfilled" }
  | { kind: "error"; message: string };

type RecoveryOutcome =
  | {
      kind: "ready";
      request: ReadyRequest;
      needsValidation: boolean;
      unverifiable: UnverifiableReason;
      /** Where an `eth_sendTransaction` goes (auth-request-route.ts); null for a signature. */
      route: TransactionRoute | null;
    }
  | { kind: "lookup_unavailable" }
  | { kind: "not_found" }
  | { kind: "expired" }
  | { kind: "fulfilled" }
  | { kind: "error"; message: string }
  | { kind: "rejected"; rejection: RequestRejection; reported: boolean };

export type OutcomeError = { code: number; message: string };

export type RecoveryDeps = {
  load: (id: string) => Promise<LoadResult>;
  requiresValidation: (id: string) => Promise<boolean>;
  connectedAddress: () => Promise<string | null>;
  postOutcome: (id: string, body: { sender: string; error: OutcomeError }) => Promise<{ ok: boolean }>;
  /** Decides where a validated transaction goes; throws as routeTransaction does. */
  route: (params: unknown[]) => Promise<TransactionRoute>;
  /**
   * Checks a validated typed-data request aimed at a Decentraland contract the page signs for; throws
   * RefusedDecentralandCall for one it won't sign (checkCreditsMetaTransaction).
   */
  checkSignature?: (method: AllowedMethod, params: unknown[]) => void;
  now?: () => number;
};

export async function recoverAuthRequest(
  id: string,
  deps: RecoveryDeps,
): Promise<RecoveryOutcome> {
  const [result, needsValidation] = await Promise.all([
    deps.load(id),
    deps.requiresValidation(id),
  ]);
  if (result.kind !== "ok") return result;

  const req = result.request;
  if (isRequestExpired(req.expiration, (deps.now ?? Date.now)())) {
    return { kind: "expired" };
  }

  const reject = async (rejection: RequestRejection): Promise<RecoveryOutcome> => {
    const sender = (await deps.connectedAddress().catch(() => null)) ?? namedSender(req.sender) ?? "";
    const reported = sender
      ? await deps
          .postOutcome(id, { sender, error: rejectionOutcome(rejection) })
          .then((res) => res.ok, () => false)
      : false;
    return { kind: "rejected", rejection, reported };
  };

  const validated = validateAuthRequest(req.method, req.params, req.sender ?? null);
  if (!validated.ok) return reject(validated.rejection);

  const { method, params } = validated.request;
  if (method === "eth_signTypedData_v3" || method === "eth_signTypedData_v4") {
    try {
      deps.checkSignature?.(method, params);
    } catch (err) {
      if (err instanceof RefusedDecentralandCall) return reject(err.rejection);
      return { kind: "error", message: (err as Error)?.message ?? "This request couldn't be checked." };
    }
  }
  let route: TransactionRoute | null = null;
  if (method === "eth_sendTransaction") {
    try {
      route = await deps.route(params);
    } catch (err) {
      // A request to a contract the page relays that it won't send is refused, and the app is told, as for a
      // malformed request.
      if (err instanceof RefusedDecentralandCall) return reject(err.rejection);
      // Nothing was decided: the request stays unanswered, and the page offers to look again.
      if (err instanceof ContractLookupUnavailable) return { kind: "lookup_unavailable" };
      return { kind: "error", message: (err as Error)?.message ?? "This request couldn't be checked." };
    }
  }
  return {
    kind: "ready",
    request: { ...req, method, params },
    needsValidation,
    unverifiable: unverifiableReason(method, params),
    route,
  };
}
