import { decodeFunctionData, encodeFunctionData, parseAbi, recoverTypedDataAddress, serializeSignature } from "viem";
import { privateKeyToAccount } from "viem/accounts";
import { afterEach, describe, expect, it, vi } from "vitest";

import { MetaTransactionError } from "@/data/lib/creators/chain/metaTransaction";

import { MANA_ABI } from "./auth-relay-abis";
import { POLYGON, type RpcCall } from "./auth-relay-contracts";
import { AUTH_REQUEST_ID_HEADER, awaitRelaySettled, exactNonceWord, relayReviewedCall } from "./auth-request-relay";
import type { LoadResult } from "./auth-request-recovery";
import { isAlreadyAnswered } from "./auth-api-client";
import { inAppRequestProvider, magicRequestProvider } from "./auth-request-signer";
import { routeTransaction } from "./auth-request-route";

const SENDER = "0x1234567890abcdef1234567890abcdef12345678";
const RECIPIENT = "0x00000000000000000000000000000000000000aa";
const POLYGON_MANA = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
const SIGNATURE = `0x${"ab".repeat(64)}1b`;
const TX_HASH = `0x${"cd".repeat(32)}`;
const tip = encodeFunctionData({ abi: MANA_ABI, functionName: "transfer", args: [RECIPIENT, 10n ** 19n] });

async function tipRoute() {
  const route = await routeTransaction([{ to: POLYGON_MANA, data: tip }], {
    relayChainId: POLYGON,
    isCollection: async () => false,
  });
  if (route.kind !== "relayed") throw new Error("expected a relayed route");
  return route;
}

function relayer(answer: unknown = { ok: true, txHash: TX_HASH }, status = 200) {
  const posted: Array<{ url: string; body: unknown; headers: Headers }> = [];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      posted.push({ url, body: JSON.parse(String(init?.body)), headers: new Headers(init?.headers) });
      return new Response(typeof answer === "string" ? answer : JSON.stringify(answer), { status });
    }),
  );
  return posted;
}

const chain = (): RpcCall =>
  vi.fn(async (_chainId: number, method: string) => (method === "eth_getCode" ? "0x" : `0x${"0".repeat(63)}5`));

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("relayReviewedCall", () => {
  it("has the account sign the reviewed call as a MetaTransaction, and the relayer submit it", async () => {
    const posted = relayer();
    const rpc = chain();
    const order: string[] = [];
    const provider = {
      request: vi.fn(async ({ method }: { method: string; params?: unknown[] }) => {
        order.push(method);
        return SIGNATURE;
      }),
    };
    const beforeSign = vi.fn(() => {
      order.push("beforeSign");
    });

    expect(await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc, beforeSign })).toBe(TX_HASH);

    // The nonce and the account's code are read on Polygon through Decentraland's RPC, not the wallet's.
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_getCode", [SENDER, "latest"]);
    expect(rpc).toHaveBeenCalledWith(POLYGON, "eth_call", [
      { to: POLYGON_MANA, data: `0x2d0335ab${SENDER.slice(2).padStart(64, "0")}` },
      "latest",
    ]);
    expect(order).toEqual(["beforeSign", "eth_signTypedData_v4"]);
    const [account, json] = provider.request.mock.calls[0][0].params as [string, string];
    expect(account).toBe(SENDER);
    expect(JSON.parse(json)).toMatchObject({
      primaryType: "MetaTransaction",
      domain: {
        name: "(PoS) Decentraland MANA",
        version: "1",
        verifyingContract: POLYGON_MANA,
        salt: `0x${(137).toString(16).padStart(64, "0")}`,
      },
      message: { nonce: 5, from: SENDER, functionSignature: tip },
    });
    expect(posted).toHaveLength(1);
    expect(posted[0].url).toBe("/transactions-api/v1/transactions");
    expect(posted[0].body).toMatchObject({ transactionData: { from: SENDER, params: [POLYGON_MANA, expect.any(String)] } });
    const relayed = (posted[0].body as { transactionData: { params: [string, string] } }).transactionData.params[1];
    expect(relayed.startsWith("0x0c53c51c")).toBe(true);
    expect(relayed).toContain(tip.slice(2));
  });

  it("asks for no signature and sends nothing when the review no longer holds", async () => {
    const posted = relayer();
    const provider = { request: vi.fn(async () => SIGNATURE) };
    const beforeSign = () => {
      throw new Error("This request expired before it was signed.");
    };
    await expect(relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign })).rejects.toThrow(
      "This request expired before it was signed.",
    );
    expect(provider.request).not.toHaveBeenCalled();
    expect(posted).toHaveLength(0);
  });

  it("asks for no signature when the nonce isn't one exact uint256 word", async () => {
    const posted = relayer();
    for (const answer of ["0x", "0x5", `0x${"0".repeat(63)}5ff`, null, `0x${(2n ** 53n).toString(16).padStart(64, "0")}`]) {
      const provider = { request: vi.fn(async () => SIGNATURE) };
      const rpc: RpcCall = vi.fn(async (_chainId: number, method: string) => (method === "eth_getCode" ? "0x" : answer));
      await expect(
        relayReviewedCall(await tipRoute(), SENDER, { provider, rpc, beforeSign: () => {} }),
        String(answer),
      ).rejects.toThrow(/no nonce|too large to sign exactly/);
      expect(provider.request).not.toHaveBeenCalled();
    }
    expect(posted).toHaveLength(0);
  });

  it("reads the nonce word exactly, up to the largest integer a JSON number holds", () => {
    const largest = `0x${BigInt(Number.MAX_SAFE_INTEGER).toString(16).padStart(64, "0")}`;
    expect(exactNonceWord(largest)).toBe(largest);
    expect(() => exactNonceWord(`0x${(BigInt(Number.MAX_SAFE_INTEGER) + 1n).toString(16).padStart(64, "0")}`)).toThrow(
      /too large/,
    );
    expect(() => exactNonceWord("")).toThrow(/no nonce/);
  });

  it("keeps the wallet's own refusal reachable", async () => {
    relayer();
    const denied = Object.assign(new Error("MetaMask: User denied message signature."), { code: 4001 });
    const provider = { request: vi.fn(async () => Promise.reject(denied)) };
    const error = await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }).catch(
      (err: unknown) => err,
    );
    expect(error).toBeInstanceOf(MetaTransactionError);
    expect((error as MetaTransactionError).cause).toBe(denied);
  });

  it("fails with the relayer's own reason when it refuses", async () => {
    relayer({ ok: false, message: "Invalid contract address", code: "invalid_contract_address" }, 400);
    const provider = { request: vi.fn(async () => SIGNATURE) };
    await expect(
      relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }),
    ).rejects.toThrow("Invalid contract address");
  });

  it("fails, rather than wait, on a relayer answer that isn't JSON or carries no transaction hash", async () => {
    const provider = { request: vi.fn(async () => SIGNATURE) };
    relayer("<html>Bad Gateway</html>", 502);
    await expect(
      relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }),
    ).rejects.toThrow("Status: 502");
    relayer({ ok: true }, 200);
    await expect(
      relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }),
    ).rejects.toThrow("without a transaction hash");
  });

  it("tells the page once the signature is in hand, right before the relayer gets it, and sends nothing when the page says no", async () => {
    const order: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => {
        order.push("post");
        return new Response(JSON.stringify({ ok: true, txHash: TX_HASH }));
      }),
    );
    const provider = {
      request: vi.fn(async () => {
        order.push("signature");
        return SIGNATURE;
      }),
    };
    const onSigned = vi.fn(() => {
      order.push("onSigned");
    });
    expect(await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {}, onSigned })).toBe(
      TX_HASH,
    );
    expect(order).toEqual(["signature", "onSigned", "post"]);

    const posted = relayer();
    const cancelled = new Error("The WalletConnect session was cancelled.");
    const error = await relayReviewedCall(await tipRoute(), SENDER, {
      provider,
      rpc: chain(),
      beforeSign: () => {},
      onSigned: () => {
        throw cancelled;
      },
    }).catch((err: unknown) => err);
    expect(posted).toHaveLength(0);
    expect(error).toBeInstanceOf(MetaTransactionError);
    expect((error as MetaTransactionError).cause).toBe(cancelled);
    expect((error as MetaTransactionError).indeterminate).toBe(false);
  });

  it("calls the outcome unknown when the signed call went to the relayer and no answer says what became of it", async () => {
    const provider = { request: vi.fn(async () => SIGNATURE) };
    const outcome = async () =>
      (await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }).then(
        () => null,
        (err: unknown) => err,
      )) as MetaTransactionError;

    vi.stubGlobal(
      "fetch",
      vi.fn(async () => Promise.reject(new TypeError("Failed to fetch"))),
    );
    expect((await outcome()).indeterminate, "a lost response").toBe(true);
    relayer("<html>Gateway Timeout</html>", 504);
    expect((await outcome()).indeterminate, "a gateway's answer").toBe(true);
    relayer({ ok: true }, 200);
    expect((await outcome()).indeterminate, "an answer with no hash").toBe(true);
    relayer({ ok: true, txHash: "0xfeed" }, 200);
    expect((await outcome()).indeterminate, "an answer whose hash isn't 32 bytes").toBe(true);

    // A failure before anything was posted is certain.
    const posted = relayer();
    const denied = {
      request: vi.fn(async () => Promise.reject(Object.assign(new Error("User denied message signature"), { code: 4001 }))),
    };
    const refusal = (await relayReviewedCall(await tipRoute(), SENDER, { provider: denied, rpc: chain(), beforeSign: () => {} }).then(
      () => null,
      (err: unknown) => err,
    )) as MetaTransactionError;
    expect(refusal.indeterminate, "the wallet's refusal").toBe(false);
    expect(posted).toHaveLength(0);
  });

  it("calls the outcome unknown when the relayer doesn't answer within its deadline, counted from the post", async () => {
    let posted = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            posted += 1;
            init?.signal?.addEventListener("abort", () => reject(init.signal?.reason));
          }),
      ),
    );
    // A slow signature doesn't eat into the relayer's time.
    const provider = { request: vi.fn(async () => new Promise<string>((resolve) => setTimeout(() => resolve(SIGNATURE), 40))) };
    const error = (await relayReviewedCall(await tipRoute(), SENDER, {
      provider,
      rpc: chain(),
      beforeSign: () => {},
      postTimeoutMs: 30,
    }).then(
      () => null,
      (err: unknown) => err,
    )) as MetaTransactionError;
    expect(posted).toBe(1);
    expect(error).toBeInstanceOf(MetaTransactionError);
    expect(error.indeterminate).toBe(true);
    expect((error.cause as Error).name).toBe("TimeoutError");
  });

  it("reads a hash the relayer starts answering just before its deadline, though the body arrives after it", async () => {
    // Real `fetch` ties the body to the request's signal: aborting it errors the body that is still arriving.
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init?: RequestInit) => {
        await new Promise((done) => setTimeout(done, 15));
        const body = new ReadableStream<Uint8Array>({
          start(controller) {
            init?.signal?.addEventListener("abort", () => controller.error(init.signal?.reason));
            setTimeout(() => {
              controller.enqueue(new TextEncoder().encode(JSON.stringify({ ok: true, txHash: TX_HASH })));
              controller.close();
            }, 45);
          },
        });
        return new Response(body, { status: 200, headers: { "content-type": "application/json" } });
      }),
    );
    const provider = { request: vi.fn(async () => SIGNATURE) };
    // The headers come at 15 ms, inside the 30 ms deadline; the body finishes at 60 ms, past it.
    expect(await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {}, postTimeoutMs: 30 })).toBe(
      TX_HASH,
    );
  });

  // The node's own answers (catalyst/shop's `POST /transactions`): only `not_sent: true` says nothing went out. The same
  // `expectation_failed` code answers a relayer that created no transaction and one that broadcast it.
  it("takes only the relayer's explicit not_sent as certain that nothing went out, and keeps its code either way", async () => {
    const provider = { request: vi.fn(async () => SIGNATURE) };
    const outcome = async () =>
      (await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }).then(
        () => null,
        (err: unknown) => err,
      )) as MetaTransactionError;
    const cases: Array<[string, Record<string, unknown>, number, boolean]> = [
      [
        "a relayer that created no transaction",
        { ok: false, not_sent: true, error: "invalid_transaction", message: "Transaction failed: dropped", code: "expectation_failed" },
        400,
        false,
      ],
      [
        "a broadcast that failed with its hash recorded",
        { ok: false, error: "expectation_failed", message: "Transaction failed: dropped", code: "expectation_failed" },
        500,
        true,
      ],
      ["a relayer that timed out, keeping the reservation", { ok: false, error: "unknown", message: "Relayer timed out", code: "unknown" }, 504, true],
      [
        "a coded refusal forwarded from an upstream relay, which never says not_sent",
        { ok: false, message: "Invalid contract address", code: "invalid_contract_address" },
        400,
        true,
      ],
    ];
    for (const [what, envelope, status, indeterminate] of cases) {
      relayer(envelope, status);
      const error = await outcome();
      expect(error, what).toBeInstanceOf(MetaTransactionError);
      expect(error.indeterminate, what).toBe(indeterminate);
      expect(error.code, what).toBe(envelope.code);
      expect(error.message, what).toBe(envelope.message);
    }
  });
});

// The node's answers to a second post for an approval request it already relays (catalyst/shop's `POST /transactions` with
// `X-Auth-Request-Id`, shared::auth_relays), read by this page as it is, before it names its request: the pages already
// deployed must never sign or post again on them. In flight and unknown carry no `not_sent`, so they are indeterminate (the
// "unknown" ending, which never resubmits); an answered request carries `not_sent`, an ordinary failure; a call already sent
// is answered with its hash.
describe("an unchanged page reading the node's answers for a request another device relays", () => {
  it("never takes them for a call to sign or send again", async () => {
    const provider = { request: vi.fn(async () => SIGNATURE) };
    const relay = async () =>
      relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} }).then(
        (hash) => hash,
        (err: unknown) => err as MetaTransactionError,
      );
    const cases: Array<[string, Record<string, unknown>, boolean]> = [
      [
        "in flight from another post",
        { ok: false, error: "relay_in_flight", message: "The approval request is being sent by another post. This call was not sent.", code: "relay_in_flight" },
        true,
      ],
      [
        "of unknown outcome from another post",
        { ok: false, error: "relay_unknown", message: "The approval request was relayed by another post whose outcome is unknown.", code: "relay_unknown" },
        true,
      ],
      [
        "answered without a relay",
        { ok: false, not_sent: true, error: "request_answered", message: "The approval request was already answered. Nothing was sent.", code: "request_answered" },
        false,
      ],
    ];
    for (const [what, envelope, indeterminate] of cases) {
      const posted = relayer(envelope, 409);
      const error = await relay();
      expect(error, what).toBeInstanceOf(MetaTransactionError);
      expect((error as MetaTransactionError).indeterminate, what).toBe(indeterminate);
      expect((error as MetaTransactionError).code, what).toBe(envelope.code);
      expect(posted, what).toHaveLength(1);
    }

    const posted = relayer({ ok: true, txHash: TX_HASH, deduplicated: true, same_call: false });
    expect(await relay(), "a call another post already sent").toBe(TX_HASH);
    expect(posted).toHaveLength(1);
  });

  it("keeps posting an outcome the auth API refuses while the call is relayed, and stops once the relay answered", () => {
    // auth_api::outcome_owned_by_relay: 409 with this `error`, while no outcome is stored. The page reads it as
    // undelivered (its retry stays offered); once the node stored the request's outcome, a post meets an answered request.
    expect(isAlreadyAnswered(`Request with id "0b9c" is answered by its relayed call; this outcome was not stored`)).toBe(false);
    expect(isAlreadyAnswered(`Request with id "0b9c" already has a response`)).toBe(true);
    expect(isAlreadyAnswered(`Request with id "0b9c" has already been fulfilled`)).toBe(true);
  });
});

describe("each kind of account produces a meta-transaction the relayer accepts", () => {
  // A throwaway key standing in for the account, whatever signs for it.
  const key = privateKeyToAccount(`0x${"7e".repeat(32)}`);
  const ACCOUNT = key.address.toLowerCase();
  const NONCE = 5n;
  const EXECUTE = parseAbi([
    "function executeMetaTransaction(address userAddress, bytes functionSignature, bytes32 sigR, bytes32 sigS, uint8 sigV) payable returns (bytes)",
  ]);

  type TypedData = { domain: Record<string, unknown>; types: Record<string, unknown>; primaryType: string; message: Record<string, unknown> };
  const signAs = (typedData: TypedData | string) => {
    const parsed = (typeof typedData === "string" ? JSON.parse(typedData) : typedData) as TypedData;
    const { EIP712Domain: _domain, ...types } = parsed.types;
    return key.signTypedData({ domain: parsed.domain, types, primaryType: parsed.primaryType, message: parsed.message } as never);
  };

  /**
   * A relayer that accepts only what MANA's `executeMetaTransaction` would: the signature, checked against the
   * MetaTransaction the contract hashes itself (its own domain, the nonce it holds), recovers to the user it names.
   */
  function verifyingRelayer() {
    const accepted: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (_url: string, init?: RequestInit) => {
        const body = JSON.parse(String(init?.body)) as { transactionData: { from: string; params: [string, `0x${string}`] } };
        const [contract, calldata] = body.transactionData.params;
        const { args } = decodeFunctionData({ abi: EXECUTE, data: calldata });
        const [user, functionSignature, r, s, v] = args as [string, `0x${string}`, `0x${string}`, `0x${string}`, number];
        const signer = await recoverTypedDataAddress({
          domain: {
            name: "(PoS) Decentraland MANA",
            version: "1",
            verifyingContract: POLYGON_MANA,
            salt: `0x${(137).toString(16).padStart(64, "0")}`,
          },
          types: {
            MetaTransaction: [
              { name: "nonce", type: "uint256" },
              { name: "from", type: "address" },
              { name: "functionSignature", type: "bytes" },
            ],
          },
          primaryType: "MetaTransaction",
          message: { nonce: NONCE, from: user as `0x${string}`, functionSignature },
          signature: serializeSignature({ r, s, v: BigInt(v) }),
        });
        const ok =
          contract === POLYGON_MANA && signer.toLowerCase() === ACCOUNT && user.toLowerCase() === ACCOUNT && functionSignature === tip;
        if (ok) accepted.push(user);
        return new Response(JSON.stringify(ok ? { ok: true, txHash: TX_HASH } : { ok: false, code: "invalid_signature", message: "Invalid signature" }), {
          status: ok ? 200 : 400,
        });
      }),
    );
    return accepted;
  }

  const rpc: RpcCall = vi.fn(async (_chainId: number, method: string) =>
    method === "eth_getCode" ? "0x" : `0x${NONCE.toString(16).padStart(64, "0")}`,
  );

  const signers: Array<[string, () => { request: (args: { method: string; params?: unknown[] }) => Promise<unknown> }]> = [
    [
      "a browser wallet",
      () => ({
        request: async ({ method, params }) =>
          method === "eth_signTypedData_v4" ? signAs((params as [string, string])[1]) : [ACCOUNT],
      }),
    ],
    [
      "an email account (the in-app signer)",
      () =>
        inAppRequestProvider(ACCOUNT, {
          personalSign: async () => "0x",
          signTypedData: async (typedData) => signAs(typedData),
        }),
    ],
    [
      "a social account (Magic)",
      () =>
        magicRequestProvider(ACCOUNT, {
          rpcProvider: {
            request: async ({ method, params }) =>
              method === "eth_accounts" ? [ACCOUNT] : signAs((params as [string, string])[1]),
          },
          user: { isLoggedIn: async () => true },
        }),
    ],
  ];

  for (const [who, provider] of signers) {
    it(`relays a tip signed by ${who}`, async () => {
      const accepted = verifyingRelayer();
      const beforeSign = vi.fn();
      expect(await relayReviewedCall(await tipRoute(), ACCOUNT, { provider: provider(), rpc, beforeSign })).toBe(TX_HASH);
      expect(accepted).toHaveLength(1);
      expect(beforeSign).toHaveBeenCalledTimes(1);
    });
  }

  it("is refused by the relayer when the signature is someone else's", async () => {
    verifyingRelayer();
    const other = privateKeyToAccount(`0x${"a7".repeat(32)}`);
    const forged = {
      request: async ({ method, params }: { method: string; params?: unknown[] }) => {
        if (method !== "eth_signTypedData_v4") return [ACCOUNT];
        const parsed = JSON.parse((params as [string, string])[1]) as TypedData;
        const { EIP712Domain: _domain, ...types } = parsed.types;
        return other.signTypedData({ domain: parsed.domain, types, primaryType: parsed.primaryType, message: parsed.message } as never);
      },
    };
    await expect(relayReviewedCall(await tipRoute(), ACCOUNT, { provider: forged, rpc, beforeSign: () => {} })).rejects.toThrow(
      "Invalid signature",
    );
  });
});

describe("naming the approval request to the node's relay", () => {
  const REQUEST_ID = "123e4567-e89b-42d3-a456-426614174000";

  it("sends the request's id with the signed call, so the relay claims the request before it sends", async () => {
    const posted = relayer();
    const provider = { request: vi.fn(async () => SIGNATURE) };
    await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {}, requestId: REQUEST_ID });
    expect(posted[0].headers.get(AUTH_REQUEST_ID_HEADER)).toBe(REQUEST_ID);
    expect(posted[0].headers.get("content-type")).toBe("application/json");
  });

  it("names none when there is no request to name", async () => {
    const posted = relayer();
    const provider = { request: vi.fn(async () => SIGNATURE) };
    await relayReviewedCall(await tipRoute(), SENDER, { provider, rpc: chain(), beforeSign: () => {} });
    expect(posted[0].headers.has(AUTH_REQUEST_ID_HEADER)).toBe(false);
  });
});

describe("awaitRelaySettled", () => {
  const ID = "123e4567-e89b-42d3-a456-426614174000";
  const ok = (relay?: unknown): LoadResult =>
    ({
      kind: "ok",
      request: { expiration: "2999-01-01T00:00:00Z", code: 1, method: "eth_sendTransaction", ...(relay ? { relay } : {}) },
    }) as LoadResult;
  const fulfilled = (relay?: unknown): LoadResult => ({ kind: "fulfilled", ...(relay ? { relay } : {}) }) as LoadResult;
  /** A node that answers `answers` in turn, the last one from then on; with no time spent waiting. */
  function node(...answers: LoadResult[]) {
    let clock = 0;
    const load = vi.fn(async (_id: string, _signal?: AbortSignal) => answers[Math.min(load.mock.calls.length - 1, answers.length - 1)]);
    const options = {
      intervalMs: 2_000,
      timeoutMs: 10_000,
      now: () => clock,
      sleep: async (ms: number) => {
        clock += ms;
        return true;
      },
    };
    return { load, options, advance: (ms: number) => (clock += ms) };
  }

  it("follows a call in flight until the node has its hash", async () => {
    const { load, options } = node(ok({ state: "in_flight" }), ok({ state: "in_flight" }), ok({ state: "sent", txHash: TX_HASH }));
    expect(await awaitRelaySettled(ID, load, options)).toEqual({ kind: "sent", txHash: TX_HASH });
    expect(load).toHaveBeenCalledTimes(3);
  });

  it("ends as unknown when the node says so, or no longer has the request", async () => {
    for (const end of [ok({ state: "unknown" }), { kind: "not_found" } as LoadResult, { kind: "expired" } as LoadResult]) {
      const { load, options } = node(ok({ state: "in_flight" }), end);
      expect(await awaitRelaySettled(ID, load, options)).toEqual({ kind: "unknown" });
    }
  });

  it("tells a call that let go of the request (nothing sent) from one the app already read", async () => {
    const released = node(ok({ state: "in_flight" }), ok());
    expect(await awaitRelaySettled(ID, released.load, released.options)).toEqual({ kind: "released" });
    const read = node(fulfilled());
    expect(await awaitRelaySettled(ID, read.load, read.options)).toEqual({ kind: "fulfilled" });
  });

  it("keeps the hash a request the app already read still shows, and follows a call still in flight there", async () => {
    const { load, options } = node(ok({ state: "in_flight" }), fulfilled({ state: "in_flight" }), fulfilled({ state: "sent", txHash: TX_HASH }));
    expect(await awaitRelaySettled(ID, load, options)).toEqual({ kind: "sent", txHash: TX_HASH });
    const unknown = node(fulfilled({ state: "unknown" }));
    expect(await awaitRelaySettled(ID, unknown.load, unknown.options)).toEqual({ kind: "unknown" });
  });

  it("asks again after a failed lookup, and gives up as pending at its deadline", async () => {
    const { load, options } = node({ kind: "error", message: "down" }, ok({ state: "in_flight" }));
    expect(await awaitRelaySettled(ID, load, options)).toEqual({ kind: "pending" });
    // Asked at 0, 2, 4, 6 and 8 seconds: the wait after the last one reaches the deadline.
    expect(load).toHaveBeenCalledTimes(5);
  });

  it("asks nothing more when a wait resumes past its deadline", async () => {
    const { load, options, advance } = node(ok({ state: "in_flight" }));
    const late = {
      ...options,
      // A throttled timer: the wait comes back long after it was due.
      sleep: async () => {
        advance(60_000);
        return true;
      },
    };
    expect(await awaitRelaySettled(ID, load, late)).toEqual({ kind: "pending" });
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("bounds a lookup that never answers by what is left of its time, and aborts it", async () => {
    const signals: AbortSignal[] = [];
    const stalled = vi.fn((_id: string, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      return new Promise<LoadResult>(() => {});
    });
    expect(await awaitRelaySettled(ID, stalled, { timeoutMs: 30, intervalMs: 10 })).toEqual({ kind: "pending" });
    expect(stalled).toHaveBeenCalledTimes(1);
    expect(signals[0]?.aborted).toBe(true);
  });

  it("asks again when one lookup outlives its own bound while time is left", async () => {
    const signals: AbortSignal[] = [];
    const load = vi.fn((_id: string, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      // The first lookup stalls; the next one finds the hash.
      return load.mock.calls.length === 1
        ? new Promise<LoadResult>(() => {})
        : Promise.resolve(ok({ state: "sent", txHash: TX_HASH }));
    });
    expect(await awaitRelaySettled(ID, load, { timeoutMs: 2_000, intervalMs: 10, lookupMs: 20 })).toEqual({
      kind: "sent",
      txHash: TX_HASH,
    });
    expect(load).toHaveBeenCalledTimes(2);
    expect(signals[0]?.aborted).toBe(true);
  });

  it("reads nothing a lookup brings back past the deadline", async () => {
    const { load: answer, options, advance } = node(ok());
    // The lookup answers that the call let go of the request, but only once the follow's time is up.
    const load = vi.fn(async (id: string, signal?: AbortSignal) => {
      advance(10_001);
      return answer(id, signal);
    });
    expect(await awaitRelaySettled(ID, load, options)).toEqual({ kind: "pending" });
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("stops following when the page left, the lookup in flight included", async () => {
    const page = new AbortController();
    const signals: AbortSignal[] = [];
    const load = vi.fn((_id: string, signal?: AbortSignal) => {
      if (signal) signals.push(signal);
      return new Promise<LoadResult>(() => {});
    });
    const following = awaitRelaySettled(ID, load, { signal: page.signal });
    page.abort();
    expect(await following).toEqual({ kind: "pending" });
    expect(signals[0]?.aborted).toBe(true);
    const left = new AbortController();
    left.abort();
    expect(await awaitRelaySettled(ID, load, { signal: left.signal })).toEqual({ kind: "pending" });
    expect(load).toHaveBeenCalledTimes(1);
  });
});
