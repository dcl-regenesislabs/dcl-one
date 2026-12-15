// from: shop@94584a5c:app/src/lib/authorizations.ts (readProvider), app/src/lib/buy-gasless.ts (readProvider,
//       waitForSettlement), app/src/lib/tx-confirm.ts
// Read-only chain access over each chain's own RPC. Upstream built an ethers JsonRpcProvider per call;
// here it is a small JSON-RPC client behind an interface, so every rail can be driven offline in tests
// and stories by installing a fake reader. The wallet is never asked to read: a wallet on another
// network would answer about the wrong chain.

import type { Hex } from "viem";

export type TxReceipt = {
  transactionHash: Hex;
  /** "reverted" is a mined status-0 receipt: final, and nothing the call did happened. */
  status: "success" | "reverted";
  blockNumber: bigint;
};

/** Each read takes an optional `signal`: a reader that honours it lets the read go once it is aborted (a deadline passed). */
export type ChainReader<Chain extends number = number> = {
  call(chainId: Chain, to: string, data: Hex, signal?: AbortSignal): Promise<Hex>;
  receipt(chainId: Chain, txHash: string, signal?: AbortSignal): Promise<TxReceipt | null>;
  balance(chainId: Chain, address: string, signal?: AbortSignal): Promise<bigint>;
  /**
   * The native balance of `address` as of block `block` (`eth_getBalance` pinned to that number, never "latest"): a node
   * that doesn't have it yet fails the read. Optional: a reader without it proves no balance as of a block.
   */
  balanceAt?(chainId: Chain, address: string, block: bigint, signal?: AbortSignal): Promise<bigint>;
  /**
   * The gas `tx` would use as of block `block` (`eth_estimateGas` pinned to that number): the read fails when the call would
   * fail there, or the node doesn't have that block yet. Optional: a reader without it estimates nothing.
   */
  estimateGasAt?(chainId: Chain, tx: { from: string; to: string; data: Hex }, block: bigint, signal?: AbortSignal): Promise<bigint>;
  /** The node's gas price, in wei (`eth_gasPrice`). Optional: a reader without it prices nothing. */
  gasPrice?(chainId: Chain, signal?: AbortSignal): Promise<bigint>;
  code(chainId: Chain, address: string, signal?: AbortSignal): Promise<Hex>;
  /**
   * A transaction's sender, target and input (null when the chain doesn't know it): what tells a split's sale apart
   * (purchase/splitEvidence.ts). Optional: a reader without it attributes nothing, and a split it checks stays held.
   */
  transaction?(chainId: Chain, txHash: string, signal?: AbortSignal): Promise<{ from: string | null; to: string | null; input: Hex } | null>;
  /**
   * Who sent a transaction and at which nonce, while the chain still knows it (null once it doesn't, or when its answer
   * is for another hash): kept by a caller as soon as it is seen, since nodes usually forget a replaced transaction.
   * `chainId` is the one the transaction signed (null for a legacy one that signed none). Optional: a reader without it
   * proves no replacement.
   */
  transactionSender?(chainId: Chain, txHash: string, signal?: AbortSignal): Promise<{ from: string; nonce: bigint; chainId: number | null } | null>;
  /**
   * How many transactions `address` had mined as of block `block` (`eth_getTransactionCount` pinned to that number, never
   * "latest" or "pending"): one whose nonce is below it can never run any more. Optional: a reader without it proves no
   * replacement.
   */
  minedTransactionCount?(chainId: Chain, address: string, block: bigint, signal?: AbortSignal): Promise<bigint>;
  /**
   * The newest block number the answering node has (`eth_blockNumber`). Optional: a reader without it proves no read is as
   * recent as a given block.
   */
  blockNumber?(chainId: Chain, signal?: AbortSignal): Promise<bigint>;
  /**
   * `call` as of block `block` (`eth_call` pinned to that number, never "latest"): a node that doesn't have it yet fails the
   * read rather than answering older state. Optional, as `blockNumber`.
   */
  callAt?(chainId: Chain, to: string, data: Hex, block: bigint, signal?: AbortSignal): Promise<Hex>;
  /**
   * The chain's finalized block time (unix seconds): what proves a credit can't be spent any more (the CreditsManager
   * refuses one once `block.timestamp >= expiresAt`). Optional: a reader without it proves no expiry, and a split held on
   * one stays held.
   */
  finalizedTime?(chainId: Chain, signal?: AbortSignal): Promise<number>;
};

export class RpcError extends Error {
  override name = "RpcError";
  constructor(
    message: string,
    readonly code: number | null = null,
    readonly data: unknown = null,
  ) {
    super(message);
  }
}

type RpcResponse = { result?: unknown; error?: { code?: number; message?: string; data?: unknown } };

let nextId = 1;

const QUANTITY = /^0x[0-9a-f]{1,64}$/i;

/**
 * An unsigned JSON-RPC quantity ("0x" and up to 64 hex digits), or null: anything else is no number, as `BigInt` would
 * read "" as 0n and `true` as 1n.
 */
function quantity(value: unknown): bigint | null {
  return typeof value === "string" && QUANTITY.test(value) ? BigInt(value) : null;
}

/** `value` as a quantity (`quantity`), or a failed read of `method`: never a number made of what isn't one. */
function amount(value: unknown, method: string): bigint {
  const n = quantity(value);
  if (n === null) throw new RpcError(`RPC ${method} answered no quantity`);
  return n;
}

export function createRpcReader<Chain extends number>({ url, fetchImpl: transport }: { url(chainId: Chain): string | null; fetchImpl?: typeof fetch }): ChainReader<Chain> {
  const fetchImpl = transport ?? ((...a: Parameters<typeof fetch>) => fetch(...a));

  async function rpc<T>(chainId: Chain, method: string, params: unknown[], signal?: AbortSignal): Promise<T> {
    const endpoint = url(chainId);
    if (!endpoint) throw new RpcError(`No RPC is configured for chain ${chainId}`);
    const res = await fetchImpl(endpoint, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: nextId++, method, params }),
      ...(signal ? { signal } : {}),
    });
    if (!res.ok) {
      // An error's body is let go, never left open: a reader that polls would leak one stream per failed read.
      void res.body?.cancel().catch(() => undefined);
      throw new RpcError(`RPC ${method} answered HTTP ${res.status}`);
    }
    const body = (await res.json()) as RpcResponse;
    if (body.error) throw new RpcError(body.error.message ?? `RPC ${method} failed`, body.error.code ?? null, body.error.data ?? null);
    return body.result as T;
  }

  return {
    call: (chainId, to, data, signal) => rpc<Hex>(chainId, "eth_call", [{ to, data }, "latest"], signal),
    callAt: (chainId, to, data, block, signal) => rpc<Hex>(chainId, "eth_call", [{ to, data }, `0x${block.toString(16)}`], signal),
    async blockNumber(chainId, signal) {
      const block = quantity(await rpc<unknown>(chainId, "eth_blockNumber", [], signal));
      if (block === null) throw new RpcError("RPC eth_blockNumber answered no block number");
      return block;
    },
    async receipt(chainId, txHash, signal) {
      const raw = await rpc<{ transactionHash?: unknown; status?: unknown; blockNumber?: unknown } | null>(chainId, "eth_getTransactionReceipt", [txHash], signal);
      if (!raw) return null;
      // Only this transaction's mined receipt is an answer: another hash's, one with no block, or a status that is neither
      // success nor revert is a failed read, never a receipt.
      const status = quantity(raw.status);
      const blockNumber = quantity(raw.blockNumber);
      const own = typeof raw.transactionHash === "string" && raw.transactionHash.toLowerCase() === txHash.toLowerCase();
      if (!own || blockNumber === null || (status !== 0n && status !== 1n)) throw new RpcError(`RPC eth_getTransactionReceipt answered no receipt of ${txHash}`);
      return { transactionHash: raw.transactionHash as Hex, status: status === 1n ? "success" : "reverted", blockNumber };
    },
    async balance(chainId, address, signal) {
      return amount(await rpc<unknown>(chainId, "eth_getBalance", [address, "latest"], signal), "eth_getBalance");
    },
    async balanceAt(chainId, address, block, signal) {
      return amount(await rpc<unknown>(chainId, "eth_getBalance", [address, `0x${block.toString(16)}`], signal), "eth_getBalance");
    },
    async estimateGasAt(chainId, tx, block, signal) {
      return amount(await rpc<unknown>(chainId, "eth_estimateGas", [{ from: tx.from, to: tx.to, data: tx.data }, `0x${block.toString(16)}`], signal), "eth_estimateGas");
    },
    async gasPrice(chainId, signal) {
      return amount(await rpc<unknown>(chainId, "eth_gasPrice", [], signal), "eth_gasPrice");
    },
    code: (chainId, address, signal) => rpc<Hex>(chainId, "eth_getCode", [address, "latest"], signal),
    async transaction(chainId, txHash, signal) {
      const raw = await rpc<{ from?: string | null; to?: string | null; input?: Hex } | null>(chainId, "eth_getTransactionByHash", [txHash], signal);
      if (!raw || typeof raw.input !== "string") return null;
      return { from: raw.from ?? null, to: raw.to ?? null, input: raw.input };
    },
    async transactionSender(chainId, txHash, signal) {
      const raw = await rpc<{ hash?: unknown; from?: unknown; nonce?: unknown; chainId?: unknown } | null>(chainId, "eth_getTransactionByHash", [txHash], signal);
      if (!raw || typeof raw.hash !== "string" || raw.hash.toLowerCase() !== txHash.toLowerCase() || typeof raw.from !== "string") return null;
      const nonce = quantity(raw.nonce);
      // A transaction with no chain id carries none (absent or null); one it carries must be a quantity, never read as none.
      const unbound = raw.chainId === undefined || raw.chainId === null;
      const chain = unbound ? null : quantity(raw.chainId);
      if (nonce === null || (!unbound && chain === null)) return null;
      return { from: raw.from.toLowerCase(), nonce, chainId: chain === null ? null : Number(chain) };
    },
    async minedTransactionCount(chainId, address, block, signal) {
      const count = quantity(await rpc<unknown>(chainId, "eth_getTransactionCount", [address, `0x${block.toString(16)}`], signal));
      if (count === null) throw new RpcError("RPC eth_getTransactionCount answered no count");
      return count;
    },
    async finalizedTime(chainId, signal) {
      const block = await rpc<{ timestamp?: Hex } | null>(chainId, "eth_getBlockByNumber", ["finalized", false], signal);
      if (!block || typeof block.timestamp !== "string") throw new RpcError("The finalized block has no time");
      return Number(BigInt(block.timestamp));
    },
  };
}

export type WaitOptions = { timeoutMs?: number; pollMs?: number; signal?: AbortSignal; now?: () => number; sleep?: (ms: number) => Promise<void> };

/**
 * Waits `ms`, or rejects with an AbortError once `signal` aborts, at once when it already has. A wait that ends on
 * its own removes its abort listener, so a loop of waits on one signal leaves no listeners behind.
 */
export const defaultSleep = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    if (signal?.aborted) return reject(new DOMException("Aborted", "AbortError"));
    const onAbort = () => {
      clearTimeout(timer);
      reject(new DOMException("Aborted", "AbortError"));
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });

/**
 * Polls for a receipt until one exists or the window closes. Null means none inside the window: the
 * transaction may still mine, which is never the same answer as a revert. Read errors are not answers
 * either; polling continues through them. Without a set `pollMs`, it polls every 500 ms for the first
 * 15 s, where a relayed transaction usually lands (Polygon makes a block about every 2 s), then every 2 s.
 */
export async function waitForReceipt<Chain extends number>(
  reader: ChainReader<Chain>,
  chainId: Chain,
  txHash: string,
  opts: WaitOptions = {},
): Promise<TxReceipt | null> {
  const timeoutMs = opts.timeoutMs ?? 120_000;
  const pollMs = (elapsedMs: number) => Math.max(opts.pollMs ?? (elapsedMs < 15_000 ? 500 : 2_000), 10);
  const now = opts.now ?? Date.now;
  const sleep = opts.sleep ?? ((ms: number) => defaultSleep(ms, opts.signal));
  const started = now();
  for (;;) {
    if (opts.signal?.aborted) throw new DOMException("Aborted", "AbortError");
    try {
      const receipt = await reader.receipt(chainId, txHash, opts.signal);
      if (receipt) return receipt;
    } catch (e) {
      if ((e as { name?: string } | null)?.name === "AbortError") throw e;
    }
    const elapsedMs = now() - started;
    if (elapsedMs >= timeoutMs) return null;
    await sleep(pollMs(elapsedMs));
  }
}


let documentReader: ChainReader | null = null;

/** One read transport per document, with each host supplying its own default factory. */
export function getDocumentShopChainReader<Chain extends number>(create: () => ChainReader<Chain>): ChainReader<Chain> {
  return (documentReader ??= create());
}

export function setDocumentShopChainReader(reader: ChainReader | null): void {
  documentReader = reader;
}
