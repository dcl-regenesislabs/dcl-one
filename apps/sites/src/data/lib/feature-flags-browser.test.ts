// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";

import { primeRemoteFlags, refreshRemoteFlags, remoteFlag, remoteFlagsPrimed, remoteFlagState, remoteFlagVariant, REMOTE_FLAG } from "@dcl/one-ui/apps/shop/remote-flags";

import { primeDappsFlags, readDappsFlags } from "./feature-flags.browser";

afterEach(() => {
  vi.unstubAllGlobals();
  primeRemoteFlags(null);
});

describe("rollout flags for a page the server did not render", () => {
  it("reads them once from this server and primes them, with their variants' payloads", async () => {
    const list = "0x00000000000000000000000000000000000000aa";
    const fetchMock = vi.fn(
      async () => new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true, "dapps-shop-my-store": true }, variants: { "dapps-shop-my-store": list } })),
    );
    vi.stubGlobal("fetch", fetchMock);
    await primeDappsFlags();
    await primeDappsFlags();
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(fetchMock).toHaveBeenCalledWith("/internal/feature-flags?variants=1", expect.anything());
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(true);
    expect(remoteFlagVariant(REMOTE_FLAG.myStore)).toBe(list);
  });

  it("still reads a bare flags map, as a server from before the variants answered", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ "dapps-shop-creator-sales": true }))));
    await primeDappsFlags();
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(true);
    expect(remoteFlagVariant(REMOTE_FLAG.myStore)).toBeNull();
  });

  it("gives the library a reader of this server, never of the service (it refuses this site's origin)", async () => {
    const fetchMock = vi.fn(async (_url: string) => new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true }, variants: {} })));
    vi.stubGlobal("fetch", fetchMock);
    const now = Date.now();
    await refreshRemoteFlags(now, readDappsFlags);
    await refreshRemoteFlags(now + 59_000, readDappsFlags);
    expect(fetchMock.mock.calls.map(([url]) => url)).toEqual(["/internal/feature-flags?variants=1"]);
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(true);
    expect(remoteFlagsPrimed()).toBe(false);
  });

  it("lets the library give up and back off when this server cannot answer", async () => {
    const fetchMock = vi.fn(async () => new Response("", { status: 503 }));
    vi.stubGlobal("fetch", fetchMock);
    const now = Date.now();
    await refreshRemoteFlags(now, readDappsFlags);
    expect(remoteFlagState(REMOTE_FLAG.creatorSales)).toBe(false);
    // How many times the library asks is its own rule: here, only that it waits and then asks this server again.
    const asked = fetchMock.mock.calls.length;
    await refreshRemoteFlags(now + 5_000, readDappsFlags);
    expect(fetchMock).toHaveBeenCalledTimes(asked);
    await refreshRemoteFlags(now + 11_000, readDappsFlags);
    expect(fetchMock.mock.calls.length).toBeGreaterThan(asked);
  });

  it("asks nothing when a hook read them from this server less than 60 s ago", async () => {
    const fetchMock = vi.fn(async () => new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true }, variants: {} })));
    vi.stubGlobal("fetch", fetchMock);
    await refreshRemoteFlags(Date.now(), readDappsFlags);
    await primeDappsFlags();
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(remoteFlagsPrimed()).toBe(false);
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(true);
  });

  it("asks nothing when a server render already primed them", async () => {
    const fetchMock = vi.fn();
    vi.stubGlobal("fetch", fetchMock);
    primeRemoteFlags({ "dapps-shop-creator-sales": false });
    await primeDappsFlags();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("leaves them off, and releases the body, when this server cannot answer", async () => {
    const cancel = vi.fn(async () => {});
    vi.stubGlobal("fetch", vi.fn(async () => ({ ok: false, status: 503, body: { cancel } }) as unknown as Response));
    await primeDappsFlags();
    expect(cancel).toHaveBeenCalledOnce();
    expect(remoteFlagsPrimed()).toBe(false);
    vi.stubGlobal("fetch", vi.fn(async () => {
      throw new TypeError("offline");
    }));
    await primeDappsFlags();
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(false);
  });

  it("rejects malformed 200 payloads (including JSON null) so lookups never throw and the library retries and backs off", async () => {
    for (const payload of ["null", "[]", "\"oops\"", "{\"flags\":null}", "{\"flags\":{\"a\":\"yes\"}}", "{\"flags\":{\"a\":true},\"variants\":null}", "{\"flags\":{\"a\":true},\"variants\":[]}", "{\"error\":\"down\"}"]) {
      primeRemoteFlags(null);
      const fetchMock = vi.fn(async () => new Response(payload, { status: 200 }));
      vi.stubGlobal("fetch", fetchMock);
      await expect(readDappsFlags(AbortSignal.timeout(1_500))).rejects.toThrow(/malformed/);
      await primeDappsFlags();
      expect(remoteFlagsPrimed()).toBe(false);
      expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(false);
      fetchMock.mockClear();
      const now = Date.now();
      await refreshRemoteFlags(now, readDappsFlags);
      const asked = fetchMock.mock.calls.length;
      expect(asked).toBeGreaterThan(0);
      expect(remoteFlagState(REMOTE_FLAG.creatorSales)).toBe(false);
      expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(false);
      await refreshRemoteFlags(now + 5_000, readDappsFlags);
      expect(fetchMock).toHaveBeenCalledTimes(asked);
    }
  });

  it("deduplicates concurrent bootstrap calls and overlapping hook reads into one request", async () => {
    let release!: (r: Response) => void;
    const fetchMock = vi.fn(() => new Promise<Response>((resolve) => (release = resolve)));
    vi.stubGlobal("fetch", fetchMock);
    const first = primeDappsFlags();
    const second = primeDappsFlags();
    const hook = refreshRemoteFlags(Date.now(), readDappsFlags);
    expect(fetchMock).toHaveBeenCalledOnce();
    release(new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true }, variants: {} })));
    await Promise.all([first, second, hook]);
    expect(fetchMock).toHaveBeenCalledOnce();
    expect(remoteFlagsPrimed()).toBe(true);
    expect(remoteFlag(REMOTE_FLAG.creatorSales)).toBe(true);
  });

  it("keeps a shared request alive when one caller aborts, and aborts it once all callers abort", async () => {
    let seenSignal!: AbortSignal;
    let release!: (r: Response) => void;
    const fetchMock = vi.fn((_url: string, init?: RequestInit) => {
      seenSignal = init!.signal!;
      return new Promise<Response>((resolve) => (release = resolve));
    });
    vi.stubGlobal("fetch", fetchMock);
    const c1 = new AbortController();
    const c2 = new AbortController();
    const p1 = readDappsFlags(c1.signal);
    const p2 = readDappsFlags(c2.signal);
    expect(fetchMock).toHaveBeenCalledOnce();
    c1.abort(new Error("first timed out"));
    await expect(p1).rejects.toThrow("first timed out");
    expect(seenSignal.aborted).toBe(false);
    release(new Response(JSON.stringify({ flags: { "dapps-shop-creator-sales": true }, variants: {} })));
    await expect(p2).resolves.toEqual({ flags: { "dapps-shop-creator-sales": true }, variants: {} });

    let seenSignal2!: AbortSignal;
    vi.stubGlobal("fetch", vi.fn((_url: string, init?: RequestInit) => {
      seenSignal2 = init!.signal!;
      return new Promise<Response>(() => {});
    }));
    const c3 = new AbortController();
    const p3 = readDappsFlags(c3.signal);
    c3.abort(new Error("only caller aborted"));
    await expect(p3).rejects.toThrow("only caller aborted");
    expect(seenSignal2.aborted).toBe(true);
  });

  it("aborts slow fetches without relying on AbortSignal.timeout (Safari <16)", async () => {
    vi.useFakeTimers();
    const origTimeout = AbortSignal.timeout;
    // Simulate Safari <16 where AbortSignal.timeout does not exist.
    Object.defineProperty(AbortSignal, "timeout", { value: undefined, configurable: true });
    try {
      let capturedSignal: AbortSignal | undefined;
      vi.stubGlobal(
        "fetch",
        vi.fn((_url: string, init?: RequestInit) => {
          capturedSignal = init?.signal ?? undefined;
          return new Promise<Response>((_resolve, reject) => {
            capturedSignal?.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
          });
        }),
      );
      const pending = primeDappsFlags();
      expect(capturedSignal?.aborted).toBe(false);
      await vi.advanceTimersByTimeAsync(1_500);
      await pending;
      expect(capturedSignal?.aborted).toBe(true);
      expect(remoteFlagsPrimed()).toBe(false);
    } finally {
      Object.defineProperty(AbortSignal, "timeout", { value: origTimeout, configurable: true });
      vi.useRealTimers();
    }
  });
});
