import { describe, expect, it, vi } from "vitest";

import { checkClockSync, isClockSynchronized, MAX_CLOCK_AHEAD_MS, MAX_CLOCK_BEHIND_MS } from "./clock-sync";

const NOW = Date.parse("2026-11-30T12:00:00Z");

describe("isClockSynchronized", () => {
  it("allows the device half of the relay's 60 s limit on either side", () => {
    expect(isClockSynchronized(NOW, NOW)).toBe(true);
    expect(isClockSynchronized(NOW + MAX_CLOCK_BEHIND_MS, NOW)).toBe(true);
    expect(isClockSynchronized(NOW + MAX_CLOCK_BEHIND_MS + 1, NOW)).toBe(false);
    expect(isClockSynchronized(NOW - MAX_CLOCK_AHEAD_MS, NOW)).toBe(true);
    expect(isClockSynchronized(NOW - MAX_CLOCK_AHEAD_MS - 1, NOW)).toBe(false);
  });

  it("warns a device running a minute or more ahead: the relay refuses a request dated over 60 s in its future", () => {
    for (const ahead of [31_000, 60_000, 2 * 60_000, 4 * 60_000]) {
      expect(isClockSynchronized(NOW - ahead, NOW), `${ahead} ms ahead`).toBe(false);
    }
  });
});

describe("checkClockSync", () => {
  const answer = (body: unknown, status = 200) =>
    vi.fn(async () => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } }));

  it("reads the relay's time from /health/live", async () => {
    const fetchImpl = answer({ timestamp: Date.now() });
    expect(await checkClockSync("/auth-api/", fetchImpl as unknown as typeof fetch)).toBe(true);
    expect(fetchImpl).toHaveBeenCalledWith("/auth-api/health/live", expect.objectContaining({ cache: "no-store" }));
    expect(await checkClockSync("/auth-api", answer({ timestamp: Date.now() + 2 * 60_000 }) as unknown as typeof fetch)).toBe(false);
  });

  it("says it couldn't tell (null), never that the clocks agree, on an error, a failed answer or no timestamp", async () => {
    const failing = vi.fn(async () => {
      throw new TypeError("Failed to fetch");
    });
    expect(await checkClockSync("/auth-api", failing as unknown as typeof fetch)).toBeNull();
    expect(await checkClockSync("/auth-api", answer({ error: "down" }, 503) as unknown as typeof fetch)).toBeNull();
    expect(await checkClockSync("/auth-api", answer({ timestamp: "soon" }) as unknown as typeof fetch)).toBeNull();
    expect(await checkClockSync("/auth-api", answer(null) as unknown as typeof fetch)).toBeNull();
  });

  // A fetch that answers only when its signal aborts, or never, as a stalled connection would.
  const stalled = () =>
    vi.fn(
      (_url: string, init?: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")), { once: true });
        }),
    );
  // A 200 whose body never finishes arriving.
  const endlessBody = () =>
    vi.fn(async () => new Response(new ReadableStream({ start() {} }), { status: 200 }));
  // The same fetches, deaf to the signal: only the page's own deadline can end the wait.
  const deaf = () => vi.fn(() => new Promise<Response>(() => {}));

  async function withoutTimeoutHelper<T>(run: () => Promise<T>): Promise<T> {
    const timeout = AbortSignal.timeout;
    Object.defineProperty(AbortSignal, "timeout", { value: undefined, configurable: true, writable: true });
    try {
      return await run();
    } finally {
      Object.defineProperty(AbortSignal, "timeout", { value: timeout, configurable: true, writable: true });
    }
  }

  it("gives up after five seconds, the body included, and lets the sign-in go on, on any browser", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      for (const legacy of [false, true]) {
        for (const [name, make] of [["no headers", stalled], ["no end to the body", endlessBody], ["a deaf fetch", deaf]] as const) {
          const fetchImpl = make();
          const run = () => {
            let settled: boolean | null | undefined;
            const check = checkClockSync("/auth-api", fetchImpl as unknown as typeof fetch).then((inSync) => (settled = inSync));
            return { check, settled: () => settled };
          };
          const { check, settled } = legacy ? await withoutTimeoutHelper(async () => run()) : run();
          await vi.advanceTimersByTimeAsync(4_999);
          expect(settled(), `${name}, legacy ${legacy}: still waiting`).toBeUndefined();
          await vi.advanceTimersByTimeAsync(1);
          await check;
          expect(settled(), `${name}, legacy ${legacy}`).toBeNull();
          const signal = (fetchImpl.mock.calls[0] as unknown[] | undefined)?.[1] as RequestInit | undefined;
          expect(signal?.signal?.aborted, `${name}, legacy ${legacy}: request aborted`).toBe(true);
        }
      }
    } finally {
      vi.useRealTimers();
    }
  });

  it("still warns on a prompt answer from a browser without AbortSignal.timeout (Safari before 16)", async () => {
    await withoutTimeoutHelper(async () => {
      const fetchImpl = answer({ timestamp: Date.now() + 5 * 60_000 });
      expect(await checkClockSync("/auth-api", fetchImpl as unknown as typeof fetch)).toBe(false);
      expect(fetchImpl).toHaveBeenCalledWith(
        "/auth-api/health/live",
        expect.objectContaining({ cache: "no-store", signal: expect.any(AbortSignal) }),
      );
    });
  });

  it("lets go of a failed answer's unread body", async () => {
    const res = new Response(JSON.stringify({ error: "down" }), { status: 503 });
    const cancel = vi.spyOn(res.body!, "cancel");
    expect(await checkClockSync("/auth-api", vi.fn(async () => res) as unknown as typeof fetch)).toBeNull();
    expect(cancel).toHaveBeenCalledOnce();
  });
});
