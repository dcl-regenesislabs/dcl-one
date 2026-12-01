import type { Hex } from "viem";
import { createIdentityWith, type AuthIdentity } from "./identity";
import { walletConnectProjectId } from "./walletconnect-config";

export type WalletConnectSession<T = AuthIdentity> = {
  uri: string;
  qrDataUrl: string;
  connected: Promise<T | null>;
  cancel: () => void;
  /** Aborted when the session is cancelled, aborted or times out; its reason says which (`AbortError`, `TimeoutError`). */
  ended: AbortSignal;
};

export { hasWalletConnect, loadWalletConnectConfig } from "./walletconnect-config";

let clientPromise: Promise<import("@walletconnect/sign-client").default> | undefined;
async function signingClient(projectId: string) {
  if (!clientPromise) {
    clientPromise = import("@walletconnect/sign-client").then(({ default: SignClient }) =>
      SignClient.init({
        projectId,
        metadata: {
          name: "Decentraland",
          description: "Sign in to Decentraland",
          url: window.location.origin,
          icons: [],
        },
      }),
    ).then((client) => {
      closeLeftoverSessions(client);
      return client;
    }).catch((error) => { clientPromise = undefined; throw error; });
  }
  return clientPromise;
}

/** One request over a paired session, to the wallet itself: `client.request` on the session's topic. */
export type WalletConnectRequest = (method: string, params: unknown[]) => Promise<unknown>;

/** How long a pairing, and the requests over it, may wait for the wallet. */
const SESSION_TIMEOUT_MS = 5 * 60_000;

// Plain errors, with no `code`: a caller reporting a wallet's own error code must not mistake these for one.
const sessionError = (name: "AbortError" | "TimeoutError", message: string) => Object.assign(new Error(message), { name });

type SigningClient = Awaited<ReturnType<typeof signingClient>>;

// The relayer's event when its connection to the relay (re)opens: @walletconnect/core's RELAYER_EVENTS.connect.
const RELAYER_CONNECT = "relayer_connect";

// Waits between attempts to close a session while the relay is connected: doubling from the first, a minute at most.
const CLOSE_RETRY_FIRST_MS = 2_000;
const CLOSE_RETRY_MAX_MS = 60_000;

/**
 * Every session this site pairs is for one sign-in or one approval, and is closed after it. The SDK keeps sessions
 * across pages, so the site keeps a record of each of its own from the moment it is paired until it is seen gone, one
 * storage key per topic (a page writes only its own sessions' keys, so tabs never overwrite each other):
 * - `open`, until `deadline`: its page may be using it until then, the end of the approval's own five minutes. A page
 *   frozen in the background, or one whose reader is in the wallet app, still owns it; after the deadline nothing does,
 *   since the page itself gives up on it then.
 * - `closing`: its page set out to close it, or left for good (`pagehide`, not into the back/forward cache).
 * A client coming up closes every recorded session its store still holds that is `closing` or past its deadline, and
 * looks again at the deadline of one that isn't yet (its page may die meanwhile). Unreadable storage reads as no
 * records: a session then stays open until it expires, as it always has.
 */
const RECORD_PREFIX = "dcl-walletconnect-session:";
// How long after a session's deadline a client looks at it again: the owner's own timeout runs first.
const RECHECK_MARGIN_MS = 5_000;

type SessionRecord = { state: "open" | "closing"; deadline: number };

function sessionStore(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function readRecord(topic: string): SessionRecord | null {
  try {
    const record = JSON.parse(sessionStore()?.getItem(RECORD_PREFIX + topic) ?? "null") as SessionRecord | null;
    return (record?.state === "open" || record?.state === "closing") && Number.isFinite(record.deadline) ? record : null;
  } catch {
    return null;
  }
}

function writeRecord(topic: string, state: SessionRecord["state"], deadline: number): void {
  try {
    sessionStore()?.setItem(RECORD_PREFIX + topic, JSON.stringify({ state, deadline }));
  } catch {
    // See above: without storage a session can't outlive its page's own close.
  }
}

function dropRecord(topic: string): void {
  try {
    sessionStore()?.removeItem(RECORD_PREFIX + topic);
  } catch {
    // Nothing to forget.
  }
}

function recordedTopics(): string[] {
  const store = sessionStore();
  const topics: string[] = [];
  try {
    for (let index = 0; store && index < store.length; index++) {
      const key = store.key(index);
      if (key?.startsWith(RECORD_PREFIX)) topics.push(key.slice(RECORD_PREFIX.length));
    }
  } catch {
    // Unreadable storage: no records.
  }
  return topics;
}

/**
 * Records a session as this page's from the moment it is paired, until `deadline`. The returned release ends the hold;
 * the closer then records it as closing until it is gone.
 */
function holdSession(topic: string, deadline: number): () => void {
  writeRecord(topic, "open", deadline);
  // A page that is left for good (reload, navigation, closing the tab) hands its session to the next client at once; one
  // put in the back/forward cache may come back, and keeps it until its deadline.
  const leave = (event: Event) => {
    if (!(event as PageTransitionEvent).persisted) writeRecord(topic, "closing", deadline);
  };
  globalThis.addEventListener?.("pagehide", leave);
  return () => globalThis.removeEventListener?.("pagehide", leave);
}

// The topics this page's client looks at again at their deadline, so each is looked at once.
const rechecks = new Set<string>();

/** Closes a recorded session no page owns any more, or looks at it again once its owner's deadline has passed. */
function settleRecord(client: SigningClient, topic: string): void {
  const record = readRecord(topic);
  if (record?.state === "open" && Date.now() < record.deadline) {
    if (rechecks.has(topic)) return;
    rechecks.add(topic);
    setTimeout(() => {
      rechecks.delete(topic);
      settleRecord(client, topic);
    }, record.deadline - Date.now() + RECHECK_MARGIN_MS);
    return;
  }
  if (!client.session.keys.includes(topic)) dropRecord(topic);
  else void sessionCloser(client, topic)().catch(() => {});
}

/**
 * Closes, as a client comes up, the recorded sessions no page owns any more: SignClient restores them from its storage
 * with nothing scheduled to close them. One no longer in the store (ended by the wallet, or expired) is forgotten.
 */
function closeLeftoverSessions(client: SigningClient): void {
  for (const topic of recordedTopics()) settleRecord(client, topic);
}

/**
 * Closes a paired session for good. `close()` coalesces concurrent attempts and resolves once the session is gone: the
 * wallet told (`wc_sessionDelete`), and the SDK's local session and keys deleted. The session is recorded as closing
 * from the first attempt until it is gone (`release` ends its page's hold), so a later page closes it if this one
 * can't. An attempt
 * that fails while the session is still in the SDK's store (the relay is unreachable, or didn't take the delete: the
 * SDK deletes the session only after telling the wallet) is retried, as long as this page lives, each time the relay
 * reconnects and, while it is connected, after a wait that doubles up to a minute; `close()` rejects with that failure
 * in the meantime.
 */
function sessionCloser(client: SigningClient, topic: string, release: () => void = () => {}): () => Promise<void> {
  let closed = false;
  let closing: Promise<void> | undefined;
  let awaitingRelay = false;
  let retry: ReturnType<typeof setTimeout> | undefined;
  let wait = CLOSE_RETRY_FIRST_MS;
  const finished = () => {
    closed = true;
    clearTimeout(retry);
    retry = undefined;
    if (awaitingRelay) {
      client.core.relayer.off?.(RELAYER_CONNECT, onRelay);
      awaitingRelay = false;
    }
    dropRecord(topic);
  };
  const close = (): Promise<void> => {
    if (closed) return Promise.resolve();
    if (!closing) {
      release();
      writeRecord(topic, "closing", readRecord(topic)?.deadline ?? Date.now());
    }
    closing ??= client
      .disconnect({ topic, reason: { code: 6000, message: "Session finished" } })
      .then(finished, (error: unknown) => {
        if (!client.session.keys.includes(topic)) {
          finished();
          return;
        }
        scheduleRetry();
        throw error;
      })
      .finally(() => {
        closing = undefined;
      });
    return closing;
  };
  const attempt = () => void close().catch(() => {});
  function onRelay() {
    awaitingRelay = false;
    attempt();
  }
  const scheduleRetry = () => {
    if (!awaitingRelay) {
      awaitingRelay = true;
      client.core.relayer.once(RELAYER_CONNECT, onRelay);
    }
    if (retry === undefined) {
      const delay = wait;
      wait = Math.min(wait * 2, CLOSE_RETRY_MAX_MS);
      retry = setTimeout(() => {
        retry = undefined;
        // While the relay is down, its return is what retries.
        if (client.core.relayer.connected) attempt();
      }, delay);
    }
  };
  return close;
}

/** `promise`, or `signal`'s reason as soon as it aborts: a wallet that never answers can't hold the caller. */
function unlessAborted<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const abort = () => reject(signal.reason);
    if (signal.aborted) abort();
    else signal.addEventListener("abort", abort, { once: true });
    promise.then(
      (value) => {
        signal.removeEventListener("abort", abort);
        resolve(value);
      },
      (error: unknown) => {
        signal.removeEventListener("abort", abort);
        reject(error);
      },
    );
  });
}

/**
 * Pairs a phone wallet for `methods` on `chainId` (Ethereum mainnet unless said otherwise) and runs `run` with the
 * account it approved on that chain and a way to send it those requests. The session is closed (sessionCloser) when
 * `run` settles, and as soon as the pairing is cancelled, aborted or left for five minutes, without waiting for the
 * wallet to answer a request it was sent (that request fails with the reason, and a late answer is dropped), a late
 * approval included. A close that fails is retried (sessionCloser), by a later page if this one is left first, and
 * still fails the session's result, as a sign-in that couldn't close its session always has.
 */
async function pairWalletConnect<T>(
  methods: string[],
  run: (address: string, request: WalletConnectRequest, signal: AbortSignal) => Promise<T>,
  opts: { signal?: AbortSignal; chainId?: number; account?: string } = {},
): Promise<WalletConnectSession<T>> {
  const projectId = walletConnectProjectId();
  if (!projectId) throw new Error("WalletConnect is not configured for this site.");
  const chainId = opts.chainId ?? 1;
  const chain = `eip155:${chainId}`;
  opts.signal?.throwIfAborted();
  const client = await signingClient(projectId);
  opts.signal?.throwIfAborted();
  const { uri, approval } = await client.connect({
    requiredNamespaces: {
      eip155: { chains: [chain], methods, events: [] },
    },
  });
  const controller = new AbortController();
  const cancel = () => controller.abort(sessionError("AbortError", "The WalletConnect session was cancelled."));
  opts.signal?.addEventListener("abort", cancel, { once: true });
  // The session's own end, which its record carries: other pages leave it alone until then.
  const deadline = Date.now() + SESSION_TIMEOUT_MS;
  const timedOut = () => controller.abort(sessionError("TimeoutError", "The wallet didn't answer within five minutes."));
  const timeout = setTimeout(timedOut, SESSION_TIMEOUT_MS);
  // A page frozen past its deadline resumes before its timer runs: anything it would do then is refused.
  const checkDeadline = () => {
    if (Date.now() >= deadline) timedOut();
    controller.signal.throwIfAborted();
  };
  const cancelled = new Promise<null>((resolve) => {
    controller.signal.addEventListener("abort", () => resolve(null), { once: true });
  });
  const work = (async () => {
    const session = await approval();
    // Recorded at once: a page lost from here on (a discarded tab, while the phone shows the prompt) leaves its
    // session to the next client that comes up.
    const end = sessionCloser(client, session.topic, holdSession(session.topic, deadline));
    // On abort the close starts at once; its failure is retried (sessionCloser) and reported by the `finally` below.
    controller.signal.addEventListener("abort", () => void end().catch(() => {}), { once: true });
    try {
      // Includes a late wallet approval after the pairing was cancelled.
      if (controller.signal.aborted) return null;
      // The account the caller expects when the wallet approved it on this chain, else the first one there.
      const onChain = (session.namespaces.eip155?.accounts ?? [])
        .map((entry) => entry.split(":"))
        .filter((parts) => parts[0] === "eip155" && parts[1] === String(chainId))
        .map((parts) => parts[2]);
      const wanted = opts.account?.toLowerCase();
      const address = onChain.find((candidate) => candidate?.toLowerCase() === wanted) ?? onChain[0];
      const { isAddress } = await import("viem");
      if (!address || !isAddress(address)) {
        throw new Error("Wallet returned no valid Ethereum account.");
      }
      checkDeadline();
      return await run(
        address.toLowerCase(),
        async (method, params) => {
          checkDeadline();
          const answer = await unlessAborted(
            client.request<unknown>({ topic: session.topic, chainId: chain, request: { method, params } }),
            controller.signal,
          );
          // An answer after the deadline is not taken: another page may already have closed this session.
          checkDeadline();
          return answer;
        },
        controller.signal,
      );
    } finally {
      await end();
    }
  })();
  const connected = Promise.race([work, cancelled]).finally(() => {
    clearTimeout(timeout);
    opts.signal?.removeEventListener("abort", cancel);
  });
  // The caller receives this promise after QR rendering; observe early failures too.
  void connected.catch(() => {});
  if (opts.signal?.aborted) cancel();
  try {
    if (!uri) throw new Error("WalletConnect did not return a pairing code.");
    const { default: qrcode } = await import("qrcode-generator");
    const qr = qrcode(0, "M");
    qr.addData(uri);
    qr.make();
    controller.signal.throwIfAborted();
    return {
      uri,
      qrDataUrl: "data:image/svg+xml;utf8," + encodeURIComponent(qr.createSvgTag({ cellSize: 6, margin: 2, scalable: true })),
      connected,
      cancel,
      ended: controller.signal,
    };
  } catch (error) {
    cancel();
    throw error;
  }
}

/** Authorize the existing Decentraland session key with a standard wallet.
 * WalletConnect carries one signature; the delegation has its own lifetime.
 */
export function startWalletConnect<T>(
  approve: (address: string, sign: (message: string) => Promise<string>) => Promise<T>,
  opts: { signal?: AbortSignal } = {},
): Promise<WalletConnectSession<T>> {
  return pairWalletConnect(
    ["personal_sign"],
    async (address, request) => {
      const { recoverMessageAddress, stringToHex } = await import("viem");
      return approve(address, async (message) => {
        const signature = (await request("personal_sign", [stringToHex(message), address])) as Hex;
        const recovered = await recoverMessageAddress({ message, signature });
        if (recovered.toLowerCase() !== address.toLowerCase()) {
          throw new Error("Wallet signature does not match the connected account.");
        }
        return signature;
      });
    },
    opts,
  );
}

/**
 * Pairs a phone wallet to answer one approval on `chainId`, the chain the request names (Ethereum mainnet unless said
 * otherwise): `run` gets the account the wallet approved there and sends it `methods`' requests; the session stays open
 * until `run` settles, or until it is cancelled, aborted or times out, then is disconnected. A sign-in's session is
 * closed once the sign-in is done, so an approval pairs its own.
 */
export function startWalletConnectApproval<T>(
  methods: string[],
  run: (address: string, request: WalletConnectRequest, signal: AbortSignal) => Promise<T>,
  opts: { signal?: AbortSignal; chainId?: number; account?: string } = {},
): Promise<WalletConnectSession<T>> {
  return pairWalletConnect(methods, run, opts);
}

export function startWalletConnectSignIn(opts: { signal?: AbortSignal; expirationMs?: number } = {}) {
  return startWalletConnect((address, sign) => createIdentityWith(address, sign, opts), opts);
}
