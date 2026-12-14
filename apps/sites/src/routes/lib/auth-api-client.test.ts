import { afterEach, describe, expect, it, vi } from "vitest";

import { authApiClient, isAlreadyAnswered } from "./auth-api-client";

const REQUEST = "123e4567-e89b-42d3-a456-426614174000";
const OUTCOME = { sender: "0x1234567890abcdef1234567890abcdef12345678", result: `0x${"cd".repeat(32)}` };

afterEach(() => {
  vi.unstubAllGlobals();
});

/**
 * The auth API answers the outcome with `status` and `body`. The body stays open, as a connection still streaming it
 * would, unless `ended`: its stream says whether it was cancelled.
 */
function answer(status: number, body: string, ended = false) {
  const cancelled = vi.fn();
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(new TextEncoder().encode(body));
      if (ended) controller.close();
    },
    cancel: cancelled,
  });
  const response = new Response(stream, { status, headers: { "content-type": "application/json" } });
  vi.stubGlobal("fetch", vi.fn(async () => response));
  return { response, cancelled };
}

describe("an outcome posted to the auth API", () => {
  it("lets go of a body it doesn't read when the outcome is taken", async () => {
    const { cancelled } = answer(200, "{}");
    expect(await authApiClient("/auth-api").deliverOutcome(REQUEST, OUTCOME)).toBe(true);
    await vi.waitFor(() => expect(cancelled).toHaveBeenCalled());
  });

  it("lets go of the body of a report whose answer isn't read", async () => {
    const { cancelled } = answer(200, "{}");
    expect(await authApiClient("/auth-api").reportOutcome(REQUEST, OUTCOME)).toBeNull();
    await vi.waitFor(() => expect(cancelled).toHaveBeenCalled());
  });

  it("reads the body of a refusal, to tell an answer already held from a failure", async () => {
    const { response } = answer(400, JSON.stringify({ error: `Request with id "${REQUEST}" already has a response` }), true);
    expect(await authApiClient("/auth-api").deliverOutcome(REQUEST, OUTCOME)).toBe(true);
    expect(response.bodyUsed).toBe(true);
    answer(503, JSON.stringify({ error: "unavailable" }), true);
    expect(await authApiClient("/auth-api").deliverOutcome(REQUEST, OUTCOME)).toBe(false);
  });
});

describe("an outcome the auth API doesn't answer in time", () => {
  it("is given up on when it is a delivery, and its request stops, so a retry doesn't run alongside it", async () => {
    let signal: AbortSignal | null | undefined;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            signal = init?.signal;
            init?.signal?.addEventListener("abort", () => reject(init.signal?.reason));
          }),
      ),
    );
    const client = authApiClient("/auth-api", { timeoutMs: 20 });
    expect(await client.deliverOutcome(REQUEST, OUTCOME)).toBe(false);
    expect(signal?.aborted).toBe(true);
    // A report nothing retries is waited for no longer, but its post goes on, so a slow one can still land.
    expect(await client.reportOutcome(REQUEST, OUTCOME)).toBeNull();
    expect(signal).toBeUndefined();
  });
});

describe("the request's validation lookup", () => {
  it("lets go of the body of a refusal it doesn't read", async () => {
    const { cancelled } = answer(503, JSON.stringify({ error: "unavailable" }));
    expect(await authApiClient("/auth-api").validationRequirement(REQUEST)).toBeNull();
    await vi.waitFor(() => expect(cancelled).toHaveBeenCalled());
  });
});

describe("isAlreadyAnswered", () => {
  it("reads the auth API's two ways of saying a request has an answer, and nothing else", () => {
    expect(isAlreadyAnswered(`Request with id "${REQUEST}" already has a response`)).toBe(true);
    expect(isAlreadyAnswered(`Request with id "${REQUEST}" has already been fulfilled`)).toBe(true);
    for (const other of ["unavailable", "", null, undefined, 400]) expect(isAlreadyAnswered(other)).toBe(false);
  });
});

describe("a request the app already read", () => {
  const ID = "123e4567-e89b-42d3-a456-426614174000";
  const HASH = `0x${"cd".repeat(32)}`;
  const gone = (body: unknown) =>
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response(JSON.stringify(body), { status: 410, headers: { "content-type": "application/json" } })),
    );

  it("keeps the relayed call the node still shows on it, its hash included", async () => {
    gone({ error: `Request with id "${ID}" has already been fulfilled`, relay: { state: "sent", txHash: HASH } });
    expect(await authApiClient("/auth-api").loadRequest(ID)).toEqual({ kind: "fulfilled", relay: { state: "sent", txHash: HASH } });
  });

  it("is plainly fulfilled when the node shows no relayed call", async () => {
    gone({ error: `Request with id "${ID}" has already been fulfilled` });
    expect(await authApiClient("/auth-api").loadRequest(ID)).toEqual({ kind: "fulfilled" });
  });

  it("is stopped by its caller's signal, and then reads as an error", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) =>
            init?.signal?.addEventListener("abort", () => reject(new DOMException("stopped", "AbortError"))),
          ),
      ),
    );
    const stop = new AbortController();
    const loading = authApiClient("/auth-api").loadRequest(ID, stop.signal);
    stop.abort();
    expect((await loading).kind).toBe("error");
  });

  it("keeps both its own deadline and its caller's signal where AbortSignal.any is missing", async () => {
    for (const fire of ["deadline", "caller"] as const) {
      const deadline = new AbortController();
      // A browser with AbortSignal.timeout and no AbortSignal.any.
      vi.stubGlobal("AbortSignal", { timeout: () => deadline.signal });
      const seen: AbortSignal[] = [];
      vi.stubGlobal(
        "fetch",
        vi.fn(
          (_url: string, init?: RequestInit) =>
            new Promise<Response>((_resolve, reject) => {
              if (init?.signal) seen.push(init.signal);
              init?.signal?.addEventListener("abort", () => reject(new DOMException("stopped", "AbortError")));
            }),
        ),
      );
      const caller = new AbortController();
      const loading = authApiClient("/auth-api").loadRequest(ID, caller.signal);
      (fire === "deadline" ? deadline : caller).abort();
      expect((await loading).kind).toBe("error");
      expect(seen[0]?.aborted).toBe(true);
      vi.unstubAllGlobals();
    }
  });
});
