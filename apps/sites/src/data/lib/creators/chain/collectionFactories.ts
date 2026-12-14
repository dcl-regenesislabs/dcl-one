// from: auth@e081cc6:src/components/Pages/RequestPage/utils.ts (isDecentralandCollection, withTimeout); addresses from
//       decentraland-transactions@3.3.0 (src/contracts/collectionFactory.ts). decentraland/auth and
//       decentraland-transactions are Apache-2.0.
// Whether a collection is Decentraland's, asked of the collection factories through the node's own RPC. The request page
// relays a call to one only if so (routes/lib/auth-relay-contracts.ts), and an email account's in-app wallet signs for
// one only if so (data/lib/auth/managed-typed-data.ts).
import { encodeFunctionData, parseAbi, type Abi } from "viem";

import { ContractName, getContract } from "./contracts";

const POLYGON = 137;
const AMOY = 80002;

const RPC_NETWORKS: Readonly<Record<number, string>> = { [POLYGON]: "polygon", [AMOY]: "amoy" };

/** What is asked of a collection factory: whether it deployed an address. */
export const COLLECTION_FACTORY_ABI: Abi = parseAbi(["function isCollectionFromFactory(address) view returns (bool)"]);

// The CollectionFactory (v2) that deployed the older collections: decentraland-transactions has it on Polygon only.
const COLLECTION_FACTORY_V2: Readonly<Record<number, string>> = {
  [POLYGON]: "0xB549B2442b2BD0a53795BC5cDcBFE0cAF7ACA9f8",
};

/** The collection factories on `chainId`: a collection either of them deployed runs Decentraland's collection code. */
export function collectionFactories(chainId: number): string[] {
  const factories: string[] = [];
  const v2 = COLLECTION_FACTORY_V2[chainId];
  if (v2) factories.push(v2);
  try {
    factories.push(getContract(ContractName.CollectionFactoryV3, chainId).address);
  } catch {
    // Not deployed on this chain.
  }
  return factories;
}

/** One JSON-RPC call on a chain, through Decentraland's read-only RPC. */
export type RpcCall = (chainId: number, method: string, params: unknown[]) => Promise<unknown>;

// A hung RPC must not hold the request on its spinner: past this, the answer is given up and counts as unavailable.
const RPC_TIMEOUT_MS = 10_000;

/**
 * Reads the chain through the node's own RPC (`/rpc/<network>`, the rpc.decentraland.org relay), never the visitor's
 * wallet: which contracts are Decentraland's decides what the page relays, and a wallet can be pointed anywhere.
 */
export function trustedRpc(fetchImpl: typeof fetch = fetch): RpcCall {
  let id = 0;
  return async (chainId, method, params) => {
    const network = RPC_NETWORKS[chainId];
    if (!network) throw new Error(`No RPC for chain ${chainId}`);
    const res = await fetchImpl(`/rpc/${network}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params }),
      signal: AbortSignal.timeout(RPC_TIMEOUT_MS),
    });
    if (!res.ok) {
      await res.body?.cancel().catch(() => {});
      throw new Error(`The RPC answered ${res.status}`);
    }
    const body = (await res.json()) as { result?: unknown; error?: { message?: string } };
    if (body.error || body.result === undefined) throw new Error(body.error?.message ?? `The RPC didn't answer ${method}`);
    return body.result;
  };
}

/** The `eth_call` result of a boolean view, read strictly: anything but a canonical 0 or 1 word is no answer. */
function readBool(result: unknown): boolean {
  if (result === `0x${"0".repeat(64)}`) return false;
  if (result === `0x${"0".repeat(63)}1`) return true;
  throw new Error("The collection factory gave an answer that is not a boolean");
}

/**
 * Whether one of the collection factories on `chainId` deployed `address`, asked of the factories themselves. A
 * factory-deployed collection runs Decentraland's collection code, so the collection ABI says what a call to it does.
 * One factory saying yes is the answer; only when none does, a lookup that failed makes the answer unknown, and it
 * throws, so an outage is never read as a verdict.
 */
export async function isDecentralandCollection(address: string, chainId: number, rpc: RpcCall): Promise<boolean> {
  const data = encodeFunctionData({ abi: COLLECTION_FACTORY_ABI, functionName: "isCollectionFromFactory", args: [address] });
  const answers = await Promise.allSettled(
    collectionFactories(chainId).map(async (factory) =>
      readBool(await rpc(chainId, "eth_call", [{ to: factory, data }, "latest"])),
    ),
  );
  if (answers.some((answer) => answer.status === "fulfilled" && answer.value)) return true;
  const failure = answers.find((answer): answer is PromiseRejectedResult => answer.status === "rejected");
  if (failure) throw failure.reason;
  return false;
}
