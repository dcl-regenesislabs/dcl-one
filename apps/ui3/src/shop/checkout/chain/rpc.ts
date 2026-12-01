import type { ChainId } from "@shop/model/chain";
import { createRpcReader as createReader, type ChainReader as WebChainReader } from "@web-core/shop-rpc";
import { rpcUrl } from "./config";

export { defaultSleep, RpcError, waitForReceipt, type TxReceipt, type WaitOptions } from "@web-core/shop-rpc";

export type ChainReader = WebChainReader<ChainId>;

export function createRpcReader(opts: { url?: (chainId: ChainId) => string | null; fetchImpl?: typeof fetch } = {}): ChainReader {
  return createReader({ url: opts.url ?? rpcUrl, fetchImpl: opts.fetchImpl });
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
