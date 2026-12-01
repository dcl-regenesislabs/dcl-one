import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { privateKeyToAccount } from "viem/accounts";
import type { Hex } from "viem";

const sdk = vi.hoisted(() => {
  // The relayer's events, which a test fires by hand (`relayer_connect` when the relay comes back).
  const listeners = new Map<string, Array<() => void>>();
  return {
    init: vi.fn(),
    connect: vi.fn(),
    request: vi.fn(),
    disconnect: vi.fn(),
    // The SDK's local session store: a topic stays in it until a disconnect reaches the wallet.
    session: { keys: [] as string[] },
    core: {
      relayer: {
        // Whether the relay connection is open (@walletconnect/core's `relayer.connected`).
        connected: true,
        once: vi.fn((event: string, listener: () => void) => {
          listeners.set(event, [...(listeners.get(event) ?? []), listener]);
        }),
        off: vi.fn((event: string, listener: () => void) => {
          listeners.set(event, (listeners.get(event) ?? []).filter((other) => other !== listener));
        }),
        listening: (event: string) => (listeners.get(event) ?? []).length,
        emit(event: string) {
          const pending = listeners.get(event) ?? [];
          listeners.delete(event);
          pending.forEach((listener) => listener());
        },
        reset: () => listeners.clear(),
      },
    },
  };
});
vi.mock("@walletconnect/sign-client", () => ({ default: { init: sdk.init } }));
const account = privateKeyToAccount(`0x${"12".repeat(32)}`);
const other = privateKeyToAccount(`0x${"34".repeat(32)}`);
const uri = `wc:${"a".repeat(64)}@2?relay-protocol=irn&symKey=${"b".repeat(64)}`;
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
const approved = { topic: "session-topic", namespaces: { eip155: { accounts: [`eip155:1:${account.address}`] } } };
let approval: ReturnType<typeof deferred<typeof approved>>;
const cancel: Array<() => void> = [];
beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  window.__DCL_PUBLIC__ = { walletConnectProjectId: "test-project" };
  approval = deferred<typeof approved>();
  sdk.init.mockResolvedValue(sdk);
  sdk.connect.mockResolvedValue({ uri, approval: () => approval.promise });
  sdk.disconnect.mockResolvedValue(undefined);
  sdk.session.keys = [];
  sdk.core.relayer.connected = true;
  sdk.core.relayer.reset();
  localStorage.clear();
  sdk.request.mockImplementation(({ request }: { request: { params: Hex[] } }) =>
    account.signMessage({ message: { raw: request.params[0]! } }),
  );
});
afterEach(() => { cancel.splice(0).forEach((stop) => stop()); delete window.__DCL_PUBLIC__; vi.unstubAllGlobals(); });
async function start(opts: { signal?: AbortSignal } = {}) {
  const { startWalletConnectSignIn } = await import("./walletconnect");
  const session = await startWalletConnectSignIn(opts);
  cancel.push(session.cancel);
  return session;
}

it("does not contact WalletConnect without a configured project", async () => {
  delete window.__DCL_PUBLIC__;
  await expect(start()).rejects.toThrow("not configured");
  expect(sdk.init).not.toHaveBeenCalled();
});

it("creates a verified Decentraland delegation and closes the wallet session", async () => {
  const session = await start();
  expect(session.uri).toBe(uri);
  expect(session.qrDataUrl).toMatch(/^data:image\/svg\+xml/);
  approval.resolve(approved);
  const identity = await session.connected;
  expect(identity?.signer).toBe(account.address.toLowerCase());
  expect(identity?.authChain[1]?.payload).toContain(identity!.ephemeral.address);
  expect(sdk.request).toHaveBeenCalledWith(expect.objectContaining({
    topic: "session-topic", chainId: "eip155:1",
    request: expect.objectContaining({ method: "personal_sign" }),
  }));
  expect(sdk.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
});

it("rejects a signature from a different wallet", async () => {
  sdk.request.mockImplementation(({ request }: { request: { params: Hex[] } }) =>
    other.signMessage({ message: { raw: request.params[0]! } }),
  );
  const session = await start();
  approval.resolve(approved);
  await expect(session.connected).rejects.toThrow("does not match");
  expect(sdk.disconnect).toHaveBeenCalled();
});

it("surfaces wallet rejection instead of leaving the QR waiting", async () => {
  const session = await start();
  approval.reject(new Error("User rejected the connection"));
  await expect(session.connected).rejects.toThrow("User rejected");
});

it("settles cancellation immediately and never signs a late approval", async () => {
  const session = await start();
  session.cancel();
  await expect(session.connected).resolves.toBeNull();
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.disconnect).toHaveBeenCalled());
  expect(sdk.request).not.toHaveBeenCalled();
});

it("ignores signatures arriving after cancellation", async () => {
  const signature = deferred<Hex>();
  sdk.request.mockReturnValue(signature.promise);
  const session = await start();
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.request).toHaveBeenCalled());
  session.cancel();
  await expect(session.connected).resolves.toBeNull();
  signature.resolve(await account.signMessage({ message: "late signature" }));
  await vi.waitFor(() => expect(sdk.disconnect).toHaveBeenCalled());
});

it("cancels startup without opening a wallet request", async () => {
  const controller = new AbortController();
  controller.abort();
  await expect(start({ signal: controller.signal })).rejects.toThrow();
  expect(sdk.connect).not.toHaveBeenCalled();
});

it("permits retry after client initialization fails", async () => {
  sdk.init.mockRejectedValueOnce(new Error("Relay unavailable"));
  await expect(start()).rejects.toThrow("Relay unavailable");
  const session = await start();
  approval.resolve(approved);
  await expect(session.connected).resolves.not.toBeNull();
  expect(sdk.init).toHaveBeenCalledTimes(2);
});

it("loads public configuration for the static explorer", async () => {
  delete window.__DCL_PUBLIC__;
  const fetcher = vi.fn().mockResolvedValue(Response.json({ walletConnectProjectId: "explorer-project" }));
  vi.stubGlobal("fetch", fetcher);
  const { loadWalletConnectConfig, hasWalletConnect } = await import("./walletconnect");
  await expect(loadWalletConnectConfig()).resolves.toBe(true);
  expect(hasWalletConnect()).toBe(true);
  await loadWalletConnectConfig();
  expect(fetcher).toHaveBeenCalledTimes(1);
});

it("rejects a failed configuration read and lets go of its body", async () => {
  delete window.__DCL_PUBLIC__;
  const failed = new Response("unavailable", { status: 503 });
  const cancel = vi.spyOn(failed.body!, "cancel");
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(failed));
  const { loadWalletConnectConfig } = await import("./walletconnect");
  await expect(loadWalletConnectConfig()).rejects.toThrow("Couldn't load wallet sign-in configuration");
  expect(cancel).toHaveBeenCalledOnce();
});

it("rejects malformed public configuration", async () => {
  delete window.__DCL_PUBLIC__;
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ walletConnectProjectId: 123 })));
  const { loadWalletConnectConfig } = await import("./walletconnect");
  await expect(loadWalletConnectConfig()).rejects.toThrow("Invalid wallet sign-in configuration");
});

async function approve(run: Parameters<typeof import("./walletconnect").startWalletConnectApproval>[1], methods = ["eth_signTypedData_v4"]) {
  const { startWalletConnectApproval } = await import("./walletconnect");
  const session = await startWalletConnectApproval(methods, run);
  cancel.push(session.cancel);
  return session;
}

it("pairs an approval for the one method it sends, and forwards it to the paired session", async () => {
  sdk.request.mockResolvedValue("0xsigned");
  let finish!: () => void;
  const session = await approve(async (address, request) => {
    const result = await request("eth_signTypedData_v4", [address, "{}"]);
    await new Promise<void>((resolve) => {
      finish = resolve;
    });
    return { address, result };
  });
  expect(sdk.connect).toHaveBeenCalledWith({
    requiredNamespaces: { eip155: { chains: ["eip155:1"], methods: ["eth_signTypedData_v4"], events: [] } },
  });
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.request).toHaveBeenCalled());
  expect(sdk.request).toHaveBeenCalledWith({
    topic: "session-topic",
    chainId: "eip155:1",
    request: { method: "eth_signTypedData_v4", params: [account.address.toLowerCase(), "{}"] },
  });
  // The session stays open while the approval is still running, and closes once it settles.
  expect(sdk.disconnect).not.toHaveBeenCalled();
  finish();
  await expect(session.connected).resolves.toEqual({ address: account.address.toLowerCase(), result: "0xsigned" });
  expect(sdk.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
});

it("sends nothing once an approval's pairing is cancelled, and still closes the session", async () => {
  const run = vi.fn(async () => true);
  const session = await approve(run);
  session.cancel();
  await expect(session.connected).resolves.toBeNull();
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.disconnect).toHaveBeenCalled());
  expect(run).not.toHaveBeenCalled();
  expect(sdk.request).not.toHaveBeenCalled();
});

it("refuses an approval from a wallet that names no Ethereum mainnet account", async () => {
  const run = vi.fn(async () => true);
  const session = await approve(run);
  approval.resolve({ ...approved, namespaces: { eip155: { accounts: [`eip155:137:${account.address}`] } } });
  await expect(session.connected).rejects.toThrow("no valid Ethereum account");
  expect(run).not.toHaveBeenCalled();
});

/** An approval whose `run` sends one request and then holds the session, as the approval page does until it is done. */
async function approveHolding(opts: { signal?: AbortSignal; chainId?: number } = {}) {
  const reply = deferred<unknown>();
  sdk.request.mockReturnValue(reply.promise);
  let sent: Promise<unknown> | undefined;
  const { startWalletConnectApproval } = await import("./walletconnect");
  const session = await startWalletConnectApproval(
    ["personal_sign"],
    (address, request) => {
      sent = request("personal_sign", ["0x6869", address]);
      void sent.catch(() => {});
      return new Promise<never>(() => {});
    },
    opts,
  );
  cancel.push(session.cancel);
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.request).toHaveBeenCalled());
  return { session, reply, sent: sent! };
}

it("ends an approval's session at once when the page aborts with a request pending, and drops the late answer", async () => {
  const controller = new AbortController();
  const { session, reply, sent } = await approveHolding({ signal: controller.signal });
  expect(sdk.disconnect).not.toHaveBeenCalled();
  controller.abort();
  // Before the wallet answers: the session is ended, and the pending request fails.
  expect(sdk.disconnect).toHaveBeenCalledTimes(1);
  expect(sdk.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
  await expect(sent).rejects.toThrow("cancelled");
  await expect(session.connected).resolves.toBeNull();
  reply.resolve("0xlate");
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(sdk.disconnect).toHaveBeenCalledTimes(1);
});

it("ends an approval's session after five minutes with a request pending, without waiting for the wallet", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    const { session, reply, sent } = await approveHolding();
    await vi.advanceTimersByTimeAsync(5 * 60_000 - 1_000);
    expect(sdk.disconnect).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(sdk.disconnect).toHaveBeenCalledTimes(1);
    await expect(sent).rejects.toThrow("didn't answer within five minutes");
    await expect(session.connected).resolves.toBeNull();
    reply.resolve("0xlate");
    await vi.advanceTimersByTimeAsync(0);
    expect(sdk.disconnect).toHaveBeenCalledTimes(1);
  } finally {
    vi.useRealTimers();
  }
});

it("pairs and sends an approval on the chain it names, and needs the wallet's account there", async () => {
  sdk.request.mockResolvedValue("0xsigned");
  const { startWalletConnectApproval } = await import("./walletconnect");
  const run = vi.fn(async (address: string, request: (method: string, params: unknown[]) => Promise<unknown>) =>
    request("eth_signTypedData_v4", [address, "{}"]),
  );
  const polygon = await startWalletConnectApproval(["eth_signTypedData_v4"], run, { chainId: 137 });
  cancel.push(polygon.cancel);
  expect(sdk.connect).toHaveBeenCalledWith({
    requiredNamespaces: { eip155: { chains: ["eip155:137"], methods: ["eth_signTypedData_v4"], events: [] } },
  });
  approval.resolve({ ...approved, namespaces: { eip155: { accounts: [`eip155:1:${account.address}`, `eip155:137:${account.address}`] } } });
  await expect(polygon.connected).resolves.toBe("0xsigned");
  expect(sdk.request).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic", chainId: "eip155:137" }));

  // A wallet that approves only a mainnet account for a Polygon approval is refused.
  approval = deferred<typeof approved>();
  sdk.connect.mockResolvedValue({ uri, approval: () => approval.promise });
  const mainnetOnly = await startWalletConnectApproval(["eth_signTypedData_v4"], run, { chainId: 137 });
  cancel.push(mainnetOnly.cancel);
  approval.resolve(approved);
  await expect(mainnetOnly.connected).rejects.toThrow("no valid Ethereum account");
  expect(run).toHaveBeenCalledTimes(1);
});

/** A relay that is gone for the first disconnect, and back for the next: the topic leaves the store only then. */
function relayLostAtFirstClose() {
  sdk.session.keys = ["session-topic"];
  sdk.disconnect.mockRejectedValueOnce(new Error("No internet connection detected")).mockImplementation(async () => {
    sdk.session.keys = [];
  });
}

it("keeps closing an aborted approval's session until the relay is back, without resending its request", async () => {
  relayLostAtFirstClose();
  const controller = new AbortController();
  const { session, reply, sent } = await approveHolding({ signal: controller.signal });
  controller.abort();
  // The approval is settled at once, whatever the relay does.
  await expect(sent).rejects.toThrow("cancelled");
  await expect(session.connected).resolves.toBeNull();
  await vi.waitFor(() => expect(sdk.core.relayer.once).toHaveBeenCalledWith("relayer_connect", expect.any(Function)));
  expect(sdk.disconnect).toHaveBeenCalledTimes(1);
  expect(sdk.session.keys).toEqual(["session-topic"]);
  reply.resolve("0xlate");
  sdk.core.relayer.emit("relayer_connect");
  await vi.waitFor(() => expect(sdk.session.keys).toEqual([]));
  expect(sdk.disconnect).toHaveBeenCalledTimes(2);
  expect(sdk.request).toHaveBeenCalledTimes(1);
});

it("closes a session once when its approval is aborted and settles at the same time", async () => {
  const closing = deferred<void>();
  sdk.disconnect.mockReturnValue(closing.promise);
  sdk.request.mockReturnValue(new Promise(() => {}));
  const controller = new AbortController();
  const { startWalletConnectApproval } = await import("./walletconnect");
  const session = await startWalletConnectApproval(
    ["personal_sign"],
    (address, request, signal) =>
      new Promise<true>((release) => {
        void request("personal_sign", ["0x6869", address]).catch(() => {});
        signal.addEventListener("abort", () => release(true), { once: true });
      }),
    { signal: controller.signal },
  );
  cancel.push(session.cancel);
  approval.resolve(approved);
  await vi.waitFor(() => expect(sdk.request).toHaveBeenCalled());
  controller.abort();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(sdk.disconnect).toHaveBeenCalledTimes(1);
  closing.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(sdk.disconnect).toHaveBeenCalledTimes(1);
});

it("fails a sign-in whose session couldn't be closed, and closes it when the relay is back", async () => {
  relayLostAtFirstClose();
  const session = await start();
  approval.resolve(approved);
  await expect(session.connected).rejects.toThrow("No internet connection");
  sdk.core.relayer.emit("relayer_connect");
  await vi.waitFor(() => expect(sdk.session.keys).toEqual([]));
  expect(sdk.disconnect).toHaveBeenCalledTimes(2);
  expect(sdk.request).toHaveBeenCalledTimes(1);
});

it("counts a session the wallet already ended as closed", async () => {
  sdk.disconnect.mockRejectedValueOnce(new Error("Session or pairing topic not found: session-topic"));
  const session = await start();
  approval.resolve(approved);
  await expect(session.connected).resolves.not.toBeNull();
  expect(sdk.core.relayer.once).not.toHaveBeenCalled();
});

it("retries a close that failed on an open relay connection, backing off up to a minute between attempts", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    // A publish that times out while the relay stays connected: no reconnect event will come to retry it.
    sdk.session.keys = ["session-topic"];
    sdk.disconnect.mockRejectedValue(new Error("Failed to publish payload, please try again."));
    const controller = new AbortController();
    const { session } = await approveHolding({ signal: controller.signal });
    controller.abort();
    await expect(session.connected).resolves.toBeNull();
    await vi.advanceTimersByTimeAsync(0);
    expect(sdk.disconnect).toHaveBeenCalledTimes(1);
    // 2s, 4s, 8s, 16s, 32s, then a minute at most.
    const waits = [[2_000, 2], [4_000, 3], [8_000, 4], [16_000, 5], [32_000, 6], [60_000, 7], [60_000, 8]] as const;
    for (const [wait, calls] of waits) {
      await vi.advanceTimersByTimeAsync(wait - 1);
      expect(sdk.disconnect).toHaveBeenCalledTimes(calls - 1);
      await vi.advanceTimersByTimeAsync(1);
      expect(sdk.disconnect).toHaveBeenCalledTimes(calls);
    }
    // Once an attempt succeeds, nothing more is tried.
    sdk.disconnect.mockImplementation(async () => {
      sdk.session.keys = [];
    });
    await vi.advanceTimersByTimeAsync(60_000);
    expect(sdk.disconnect).toHaveBeenCalledTimes(9);
    expect(sdk.session.keys).toEqual([]);
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(sdk.disconnect).toHaveBeenCalledTimes(9);
    expect(sdk.request).toHaveBeenCalledTimes(1);
  } finally {
    vi.useRealTimers();
  }
});

it("waits for the relay to come back before retrying a close, rather than retrying while it's down", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    relayLostAtFirstClose();
    sdk.core.relayer.connected = false;
    const controller = new AbortController();
    const { session } = await approveHolding({ signal: controller.signal });
    controller.abort();
    await expect(session.connected).resolves.toBeNull();
    await vi.advanceTimersByTimeAsync(5 * 60_000);
    expect(sdk.disconnect).toHaveBeenCalledTimes(1);
    sdk.core.relayer.connected = true;
    sdk.core.relayer.emit("relayer_connect");
    await vi.advanceTimersByTimeAsync(0);
    expect(sdk.disconnect).toHaveBeenCalledTimes(2);
    expect(sdk.session.keys).toEqual([]);
  } finally {
    vi.useRealTimers();
  }
});

/** A client as SignClient.init restores it in a new page: its stored sessions are back, and nothing else is. */
function restoredClient(keys: string[]) {
  const client = {
    connect: vi.fn(),
    request: vi.fn(),
    disconnect: vi.fn(async ({ topic }: { topic: string }) => {
      client.session.keys = client.session.keys.filter((key) => key !== topic);
    }),
    session: { keys },
    core: { relayer: { connected: true, once: vi.fn() } },
  };
  return client;
}

// The reload tests run on fake timers: dropping them with the test drops the first page's pending retry with it.
it("closes, in the next page, a session whose close failed before the page was left", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    // The relay is unreachable for as long as the first page lives.
    sdk.session.keys = ["session-topic"];
    sdk.disconnect.mockRejectedValue(new Error("No internet connection detected"));
    const controller = new AbortController();
    const { session } = await approveHolding({ signal: controller.signal });
    controller.abort();
    await expect(session.connected).resolves.toBeNull();
    await vi.waitFor(() => expect(sdk.disconnect).toHaveBeenCalledTimes(1));

    // The page is reloaded: its client and the retry it scheduled are gone; SignClient restores the stored session.
    vi.resetModules();
    const next = restoredClient(["session-topic", "kept-topic"]);
    sdk.init.mockResolvedValueOnce(next);
    approval = deferred<typeof approved>();
    next.connect.mockResolvedValue({ uri, approval: () => approval.promise });
    const { startWalletConnectApproval } = await import("./walletconnect");
    const pairing = await startWalletConnectApproval(["personal_sign"], async () => true);
    cancel.push(pairing.cancel);

    // The leftover session is closed as soon as the client is up, and only it: no request is sent over it.
    await vi.waitFor(() => expect(next.session.keys).toEqual(["kept-topic"]));
    expect(next.disconnect).toHaveBeenCalledTimes(1);
    expect(next.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
    expect(next.request).not.toHaveBeenCalled();
    expect(sdk.disconnect).toHaveBeenCalledTimes(1);

    // Closed, it is forgotten: a third page has nothing left to close.
    vi.resetModules();
    const third = restoredClient(["kept-topic"]);
    sdk.init.mockResolvedValueOnce(third);
    third.connect.mockResolvedValue({ uri, approval: () => new Promise(() => {}) });
    const { startWalletConnectApproval: startAgain } = await import("./walletconnect");
    const again = await startAgain(["personal_sign"], async () => true);
    cancel.push(again.cancel);
    await vi.advanceTimersByTimeAsync(0);
    expect(third.disconnect).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it("forgets a session to close that the next page's client no longer holds", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    sdk.session.keys = ["session-topic"];
    sdk.disconnect.mockRejectedValue(new Error("No internet connection detected"));
    const controller = new AbortController();
    const { session } = await approveHolding({ signal: controller.signal });
    controller.abort();
    await expect(session.connected).resolves.toBeNull();
    await vi.waitFor(() => expect(sdk.disconnect).toHaveBeenCalledTimes(1));

    // The session expired, or the wallet ended it, before the next page: nothing to close there, and nothing later.
    for (const page of [1, 2]) {
      vi.resetModules();
      const next = restoredClient([]);
      sdk.init.mockResolvedValueOnce(next);
      next.connect.mockResolvedValue({ uri, approval: () => new Promise(() => {}) });
      const { startWalletConnectApproval } = await import("./walletconnect");
      const pairing = await startWalletConnectApproval(["personal_sign"], async () => true);
      cancel.push(pairing.cancel);
      await vi.advanceTimersByTimeAsync(0);
      expect(next.disconnect, `page ${page}`).not.toHaveBeenCalled();
    }
  } finally {
    vi.useRealTimers();
  }
});

/** A new page's client, restored with `keys`, started by a pairing that waits: what its start-up closes is the test. */
async function nextPage(keys: string[]) {
  vi.resetModules();
  const next = restoredClient(keys);
  sdk.init.mockResolvedValueOnce(next);
  next.connect.mockResolvedValue({ uri, approval: () => new Promise(() => {}) });
  const { startWalletConnectApproval } = await import("./walletconnect");
  const pairing = await startWalletConnectApproval(["personal_sign"], async () => true);
  cancel.push(pairing.cancel);
  await vi.advanceTimersByTimeAsync(0);
  return next;
}

/** An approval on `topic` whose request waits on the wallet, as a tab does while the phone shows its prompt. */
async function holdTopic(topic: string) {
  approval = deferred<typeof approved>();
  sdk.connect.mockResolvedValue({ uri, approval: () => approval.promise });
  sdk.request.mockReturnValue(new Promise(() => {}));
  const { startWalletConnectApproval } = await import("./walletconnect");
  const session = await startWalletConnectApproval(["personal_sign"], (address, request) => {
    void request("personal_sign", ["0x6869", address]).catch(() => {});
    return new Promise<never>(() => {});
  });
  approval.resolve({ ...approved, topic });
  await vi.waitFor(() => expect(sdk.request).toHaveBeenCalledWith(expect.objectContaining({ topic })));
  return session;
}

const FAKE_CLOCK = { toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] } as const;

it("closes, from a later page, a session whose page vanished while the phone showed its prompt", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    await holdTopic("session-topic");
    expect(sdk.disconnect).not.toHaveBeenCalled();

    // The tab is discarded: no abort, no close, nothing more from it. Its approval would have ended long since.
    vi.setSystemTime(Date.now() + 10 * 60_000);
    const next = await nextPage(["session-topic"]);
    expect(next.disconnect).toHaveBeenCalledTimes(1);
    expect(next.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
    expect(next.request).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it("leaves alone a session another tab is still using", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    await holdTopic("session-topic");
    // Its tab keeps saying it is there.
    await vi.advanceTimersByTimeAsync(4 * 60_000);
    const other = await nextPage(["session-topic"]);
    expect(other.disconnect).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it("hands a session to the next page at once when its page is left", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    await holdTopic("session-topic");
    window.dispatchEvent(new Event("pagehide"));
    const next = await nextPage(["session-topic"]);
    expect(next.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
  } finally {
    vi.useRealTimers();
  }
});

it("keeps each tab's sessions in records of their own, so one tab's close never touches another's", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  const writes = vi.spyOn(Storage.prototype, "setItem");
  const removes = vi.spyOn(Storage.prototype, "removeItem");
  try {
    sdk.session.keys = ["topic-a", "topic-b"];
    // Tab A and tab B, each with its own module and its own approval.
    const tabA = await holdTopic("topic-a");
    vi.resetModules();
    await holdTopic("topic-b");

    // Tab A's approval ends and its session closes: only its own record is written or removed.
    writes.mockClear();
    removes.mockClear();
    sdk.disconnect.mockImplementation(async ({ topic }: { topic: string }) => {
      sdk.session.keys = sdk.session.keys.filter((key) => key !== topic);
    });
    tabA.cancel();
    await vi.advanceTimersByTimeAsync(0);
    expect(sdk.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "topic-a" }));
    const keys = [...writes.mock.calls, ...removes.mock.calls].map(([key]) => key as string);
    expect(keys.length).toBeGreaterThan(0);
    expect(keys.every((key) => key.includes("topic-a")), keys.join(", ")).toBe(true);

    // Tab B is then lost mid-prompt; a later page still finds its session and closes it.
    vi.setSystemTime(Date.now() + 10 * 60_000);
    const next = await nextPage(["topic-b"]);
    expect(next.disconnect).toHaveBeenCalledTimes(1);
    expect(next.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "topic-b" }));
  } finally {
    writes.mockRestore();
    removes.mockRestore();
    vi.useRealTimers();
  }
});

it("closes a session a dead page left, from a client that saw it while it was still being used, once its time is up", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    // The owner's own close never lands: it dies with the approval still open.
    sdk.disconnect.mockReturnValue(new Promise(() => {}));
    await holdTopic("session-topic");
    // Another tab comes up while the approval is live, and leaves it alone.
    const observer = await nextPage(["session-topic"]);
    expect(observer.disconnect).not.toHaveBeenCalled();
    // The owner is gone; once the approval's five minutes are up, the observer closes what it left.
    await vi.advanceTimersByTimeAsync(5 * 60_000 + 5_000);
    expect(observer.disconnect).toHaveBeenCalledWith(expect.objectContaining({ topic: "session-topic" }));
  } finally {
    vi.useRealTimers();
  }
});

it("leaves a live approval alone while its page is frozen past a minute, until its own deadline", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    await holdTopic("session-topic");
    // The browser freezes the tab while the reader is in the wallet app: no timer runs for a minute and a half.
    vi.setSystemTime(Date.now() + 90_000);
    const other = await nextPage(["session-topic"]);
    expect(other.disconnect).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it("drops a wallet answer that comes after the approval's deadline, even when its timer hasn't run yet", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    const { session, reply, sent } = await approveHolding();
    // A frozen tab resumes past the deadline: the answer is there before the timeout timer runs.
    vi.setSystemTime(Date.now() + 5 * 60_000 + 1_000);
    reply.resolve("0xlate");
    await expect(sent).rejects.toThrow("didn't answer within five minutes");
    await expect(session.connected).resolves.toBeNull();
  } finally {
    vi.useRealTimers();
  }
});

it("keeps the session of a page put in the back/forward cache, which may come back", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    await holdTopic("session-topic");
    window.dispatchEvent(Object.defineProperty(new Event("pagehide"), "persisted", { value: true }));
    const next = await nextPage(["session-topic"]);
    expect(next.disconnect).not.toHaveBeenCalled();
  } finally {
    vi.useRealTimers();
  }
});

it("stops listening for the relay once a timed retry closed the session", async () => {
  vi.useFakeTimers(FAKE_CLOCK as never);
  try {
    sdk.session.keys = ["session-topic"];
    sdk.disconnect.mockRejectedValueOnce(new Error("Failed to publish payload")).mockImplementation(async () => {
      sdk.session.keys = [];
    });
    const controller = new AbortController();
    const { session } = await approveHolding({ signal: controller.signal });
    controller.abort();
    await expect(session.connected).resolves.toBeNull();
    await vi.advanceTimersByTimeAsync(0);
    expect(sdk.core.relayer.listening("relayer_connect")).toBe(1);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(sdk.session.keys).toEqual([]);
    expect(sdk.core.relayer.listening("relayer_connect")).toBe(0);
  } finally {
    vi.useRealTimers();
  }
});

it("approves with the account the request names when the wallet approves several", async () => {
  sdk.request.mockResolvedValue("0xsigned");
  const run = vi.fn(async (address: string) => address);
  const { startWalletConnectApproval } = await import("./walletconnect");
  const session = await startWalletConnectApproval(["personal_sign"], run, { account: other.address });
  cancel.push(session.cancel);
  approval.resolve({ ...approved, namespaces: { eip155: { accounts: [`eip155:1:${account.address}`, `eip155:1:${other.address}`] } } });
  await expect(session.connected).resolves.toBe(other.address.toLowerCase());
});
