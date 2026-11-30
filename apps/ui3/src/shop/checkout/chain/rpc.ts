import type { ChainId } from "@shop/model/chain";
import type { ChainReader, TxReceipt } from "@web-core/shop-rpc";

export { createRpcReader, shopChainReader, setShopChainReader, RpcError, type ChainReader, type TxReceipt } from "@web-core/shop-rpc";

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
export async function waitForReceipt(
  reader: ChainReader,
  chainId: ChainId,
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
