// The Shop API client: the endpoint table over a transport, signed by a signer, at a base. All of them are given:
// the client reads no configuration and reaches for no network or identity of its own. The browser host's wiring
// (where the API is, fetch, who signs, the document's client) is the host's (the /play web host: shop/api/host.ts).

import { SHOP_API_PREFIX, templateParams, type Endpoint } from "./endpoints";
import type { ShopSigner, ShopTransport, TransportRequest } from "./signer";
import { assertReviewLive, type ReviewToken } from "../model/review";

export type ShopApiMode = "canonical" | "legacy";

export type QueryParams = Record<string, string | number | boolean | null | undefined | (string | number)[]>;

export class ShopApiError extends Error {
  override name = "ShopApiError";
  constructor(
    message: string,
    readonly status: number,
    readonly url: string,
    readonly body: unknown = null,
    readonly code: string = "",
  ) {
    super(message);
  }
}

export function isShopApiError(e: unknown): e is ShopApiError {
  return e instanceof ShopApiError || (e as { name?: string } | null)?.name === "ShopApiError";
}

export type RequestInput = {
  params?: Record<string, string | number>;
  query?: QueryParams;
  body?: unknown;
  signal?: AbortSignal;
  metadata?: Record<string, unknown>;
  headers?: Record<string, string>;
  /**
   * The confirmation a write is for (`../model/review`): read before it is signed and again after, right before the
   * transport, so a review that ended while the request was signed sends nothing (`ReviewEndedError`).
   */
  review?: ReviewToken;
  /**
   * Run once the request is signed, right before it is handed to the transport: a throw stops it there, and nothing is sent.
   * For a caller whose request may have stopped being wanted while it was signed.
   */
  beforeSend?: () => void;
};

/** Errors raised before anything was handed to the transport: this client's own, or its signer's (raisedBeforeTransport). */
const local = new WeakSet<object>();
function raisedLocally<E>(e: E): E | Error {
  const error = e != null && typeof e === "object" ? e : new Error(String(e));
  local.add(error);
  return error;
}

/** Whether `e` is an error this client raised itself before anything was handed to the transport: nothing was sent. */
export function raisedBeforeTransport(e: unknown): boolean {
  return e != null && typeof e === "object" && local.has(e);
}

export type ShopApiOptions = {
  /** Where the API is, as the host resolved it; one trailing slash is dropped. */
  base: string;
  mode: ShopApiMode;
  /** Who signs the non-public routes; none, and a signed route fails before the transport. */
  signer?: ShopSigner | null | (() => ShopSigner | null | Promise<ShopSigner | null>);
  transport: ShopTransport;
};

export type ShopApi = {
  readonly mode: ShopApiMode;
  readonly base: string;
  path(endpoint: Endpoint, params?: RequestInput["params"]): string;
  url(endpoint: Endpoint, input?: Pick<RequestInput, "params" | "query">): string;
  request<T>(endpoint: Endpoint, input?: RequestInput): Promise<T>;
};

function buildQuery(query?: QueryParams): string {
  if (!query) return "";
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value === undefined || value === null || value === "") continue;
    if (Array.isArray(value)) for (const item of value) params.append(key, String(item));
    else params.set(key, String(value));
  }
  const qs = params.toString();
  return qs ? `?${qs}` : "";
}

function fill(template: string, params: RequestInput["params"] = {}): string {
  for (const name of templateParams(template)) {
    if (params[name] === undefined || params[name] === "") throw new TypeError(`missing path parameter {${name}} for ${template}`);
  }
  return template.replace(/\{([A-Za-z]+)\}/g, (_, name: string) => encodeURIComponent(String(params[name])));
}

function parseBody(text: string): unknown {
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

export function createShopApi(opts: ShopApiOptions): ShopApi {
  const { mode, transport } = opts;
  const base = opts.base.replace(/\/$/, "");
  const resolveSigner = async () => (typeof opts.signer === "function" ? await opts.signer() : (opts.signer ?? null));

  const api: ShopApi = {
    mode,
    base,
    path(endpoint, params) {
      if (mode === "legacy") {
        if (!endpoint.legacy) {
          throw raisedLocally(
            new ShopApiError(`${endpoint.method} ${SHOP_API_PREFIX}${endpoint.path} has no local legacy alias`, 0, endpoint.path, null, "noLegacyAlias"),
          );
        }
        return fill(endpoint.legacy, params);
      }
      return SHOP_API_PREFIX + fill(endpoint.path, params);
    },
    url(endpoint, input = {}) {
      return `${base}${api.path(endpoint, input.params)}${buildQuery(input.query)}`;
    },
    async request<T>(endpoint: Endpoint, input: RequestInput = {}): Promise<T> {
      const url = api.url(endpoint, input);
      const headers: Record<string, string> = { accept: "application/json", ...(input.headers ?? {}) };
      const hasBody = input.body !== undefined && input.body !== null;
      if (hasBody) headers["content-type"] = "application/json";
      let signer: Awaited<ReturnType<typeof resolveSigner>> = null;
      try {
        signer = endpoint.auth === "public" ? null : await resolveSigner();
      } catch (e) {
        throw raisedLocally(e);
      }
      if (endpoint.auth === "signed" && !signer) {
        throw raisedLocally(new ShopApiError("Sign in to continue.", 401, url, null, "signInRequired"));
      }
      const signPath = new URL(url, "http://shop.invalid").pathname;
      try {
        if (input.review) assertReviewLive(input.review);
        if (signer) Object.assign(headers, await signer.sign(endpoint.method, signPath, input.metadata ?? {}));
        if (input.review) assertReviewLive(input.review);
        // The caller's last word, signed and not yet sent: a throw keeps it from going.
        if (input.beforeSend) {
          input.beforeSend();
          // The callback can end the review itself, and then the write must not go either.
          if (input.review) assertReviewLive(input.review);
        }
      } catch (e) {
        throw raisedLocally(e);
      }
      const req: TransportRequest = {
        url,
        method: endpoint.method,
        headers,
        body: hasBody ? JSON.stringify(input.body) : undefined,
        signal: input.signal,
        signed: !!signer,
        signPath,
      };
      let res: { status: number; body: string };
      try {
        res = await transport(req);
      } catch (err) {
        if ((err as { name?: string } | null)?.name === "AbortError") throw err;
        throw new ShopApiError(`Shop request failed: ${(err as Error)?.message ?? "network error"}`, 0, url, null, "network");
      }
      const body = parseBody(res.body);
      if (res.status < 200 || res.status >= 300) {
        const serverError =
          body && typeof body === "object" ? ((body as { error?: string; message?: string }).error ?? (body as { message?: string }).message) : undefined;
        const message = serverError || (typeof body === "string" && body) || `Shop API returned ${res.status}`;
        const code = body && typeof body === "object" && typeof (body as { code?: unknown }).code === "string"
          ? (body as { code: string }).code : serverError ?? "";
        throw new ShopApiError(message, res.status, url, body, code);
      }
      return body as T;
    },
  };
  return api;
}

export function insufficientCredits(e: unknown): { balanceCents: number; requiredCents: number } | null {
  if (!isShopApiError(e) || e.status !== 402) return null;
  const body = e.body as { balanceCents?: unknown; requiredCents?: unknown } | null;
  return body && typeof body.balanceCents === "number" && typeof body.requiredCents === "number"
    ? { balanceCents: body.balanceCents, requiredCents: body.requiredCents }
    : null;
}

export function creditsDisabled(e: unknown): boolean {
  return isShopApiError(e) && e.status === 404 && e.code === "USD credits are not enabled";
}

/** The node refused a credit because a line's quote changed since it was read (409 "Price changed", naming the lines). */
export function creditPriceChanged(e: unknown): boolean {
  return isShopApiError(e) && e.status === 409 && Array.isArray((e.body as { lines?: unknown } | null)?.lines);
}

/** The node refused a credit because its `operationId` was already authorized for other lines (409 `operation_reused`). */
export function creditOperationReused(e: unknown): boolean {
  return isShopApiError(e) && e.status === 409 && (e.body as { code?: unknown } | null)?.code === "operation_reused";
}

/** The node refused a credit because the buyer has too many purchases in progress: a 409 that is neither of the above. */
export function tooManyLiveCredits(e: unknown): boolean {
  return isShopApiError(e) && e.status === 409 && !creditPriceChanged(e) && !creditOperationReused(e);
}
