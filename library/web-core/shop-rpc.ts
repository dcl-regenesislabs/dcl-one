// from: shop@94584a5c:app/src/lib/authorizations.ts (readProvider), app/src/lib/buy-gasless.ts (readProvider,
//       waitForSettlement), app/src/lib/tx-confirm.ts
// Read-only chain access over each chain's own RPC. Upstream built an ethers JsonRpcProvider per call;
// here it is a small JSON-RPC client behind an interface, so every rail can be driven offline in tests
// and stories by installing a fake reader. The wallet is never asked to read: a wallet on another
// network would answer about the wrong chain.

import type { Hex } from "viem";

import { pageOverride } from "./shop-chain-env";

type ChainId = number;

export function rpcUrl(chainId: number): string | null {
  const override = pageOverride<{ rpc?: Partial<Record<number, string>> }>("__SHOP_CHAIN__")?.rpc?.[chainId];
  if (override) return override;
  switch (chainId) {
    case 1: return import.meta.env?.VITE_SHOP_RPC_ETHEREUM?.trim() || "https://rpc.decentraland.org/mainnet";
    case 137: return import.meta.env?.VITE_SHOP_RPC_POLYGON?.trim() || "https://rpc.decentraland.org/polygon";
    case 11_155_111: return import.meta.env?.VITE_SHOP_RPC_SEPOLIA?.trim() || "https://rpc.decentraland.org/sepolia";
    case 80_002: return import.meta.env?.VITE_SHOP_RPC_AMOY?.trim() || "https://rpc.decentraland.org/amoy";
    default: return null;
  }
}

export type TxReceipt = {
  transactionHash: Hex;
  /** "reverted" is a mined status-0 receipt: final, and nothing the call did happened. */
  status: "success" | "reverted";
  blockNumber: bigint;
};

/** Each read takes an optional `signal`: a reader that honours it lets the read go once it is aborted (a deadline passed). */
export type ChainReader = {
  call(chainId: ChainId, to: string, data: Hex, signal?: AbortSignal): Promise<Hex>;
  receipt(chainId: ChainId, txHash: string, signal?: AbortSignal): Promise<TxReceipt | null>;
  balance(chainId: ChainId, address: string, signal?: AbortSignal): Promise<bigint>;
  code(chainId: ChainId, address: string, signal?: AbortSignal): Promise<Hex>;
  /**
   * A transaction's sender, target and input (null when the chain doesn't know it): what tells a split's sale apart
   * (purchase/splitEvidence.ts). Optional: a reader without it attributes nothing, and a split it checks stays held.
   */
  transaction?(chainId: ChainId, txHash: string, signal?: AbortSignal): Promise<{ from: string | null; to: string | null; input: Hex } | null>;
  /**
   * The chain's finalized block time (unix seconds): what proves a credit can't be spent any more (the CreditsManager
   * refuses one once `block.timestamp >= expiresAt`). Optional: a reader without it proves no expiry, and a split held on
   * one stays held.
   */
  finalizedTime?(chainId: ChainId, signal?: AbortSignal): Promise<number>;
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

export function createRpcReader(opts: { url?: (chainId: ChainId) => string | null; fetchImpl?: typeof fetch } = {}): ChainReader {
  const urlFor = opts.url ?? rpcUrl;
  const fetchImpl = opts.fetchImpl ?? ((...a: Parameters<typeof fetch>) => fetch(...a));

  async function rpc<T>(chainId: ChainId, method: string, params: unknown[], signal?: AbortSignal): Promise<T> {
    const url = urlFor(chainId);
    if (!url) throw new RpcError(`No RPC is configured for chain ${chainId}`);
    const res = await fetchImpl(url, {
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
    async receipt(chainId, txHash, signal) {
      const raw = await rpc<{ transactionHash: Hex; status: Hex; blockNumber: Hex } | null>(chainId, "eth_getTransactionReceipt", [txHash], signal);
      if (!raw) return null;
      return {
        transactionHash: raw.transactionHash,
        status: BigInt(raw.status) === 1n ? "success" : "reverted",
        blockNumber: BigInt(raw.blockNumber),
      };
    },
    balance: async (chainId, address, signal) => BigInt(await rpc<Hex>(chainId, "eth_getBalance", [address, "latest"], signal)),
    code: (chainId, address, signal) => rpc<Hex>(chainId, "eth_getCode", [address, "latest"], signal),
    async transaction(chainId, txHash, signal) {
      const raw = await rpc<{ from?: string | null; to?: string | null; input?: Hex } | null>(chainId, "eth_getTransactionByHash", [txHash], signal);
      if (!raw || typeof raw.input !== "string") return null;
      return { from: raw.from ?? null, to: raw.to ?? null, input: raw.input };
    },
    async finalizedTime(chainId, signal) {
      const block = await rpc<{ timestamp?: Hex } | null>(chainId, "eth_getBlockByNumber", ["finalized", false], signal);
      if (!block || typeof block.timestamp !== "string") throw new RpcError("The finalized block has no time");
      return Number(BigInt(block.timestamp));
    },
  };
}

let shared: ChainReader | null = null;

/** The document's reader: each chain's configured read-only RPC. */
export function shopChainReader(): ChainReader {
  shared ??= createRpcReader();
  return shared;
}

/** Tests, stories and hosts with their own RPC install a reader here. */
export function setShopChainReader(reader: ChainReader | null): void {
  shared = reader;
}
