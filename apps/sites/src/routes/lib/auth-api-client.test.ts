import { afterEach, describe, expect, it, vi } from "vitest";

import { authApiClient } from "./auth-api-client";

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
