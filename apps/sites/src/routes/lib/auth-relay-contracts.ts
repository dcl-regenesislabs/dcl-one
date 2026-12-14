// from: auth@e081cc6:src/shared/auth/decentralandContracts.ts (decodeKnownContractCall, FORWARDING_FUNCTIONS,
//       resolveKnownDecentralandContract), src/components/Pages/RequestPage/utils.ts (isDecentralandCollection,
//       withTimeout, getMetaTransactionChainId); addresses from decentraland-transactions@3.3.0
//       (src/contracts/collectionFactory.ts). decentraland/auth and decentraland-transactions are Apache-2.0.
// The Decentraland contracts a request's transaction is relayed to instead of being sent by the wallet, and the reading of
// a call to one. Only the targets the Explorer sends here are recognized: MANA (a tip) and a wearable collection (a gift),
// on the chain Decentraland relays meta-transactions on. Any other transaction goes to the wallet, as it always has.
import { decodeFunctionData, encodeFunctionData, toFunctionSelector, type Abi, type AbiFunction } from "viem";

import {
  ContractName,
  getCollectionContract,
  getContract,
  type ContractData,
} from "@/data/lib/creators/chain/contracts";

import { COLLECTION_ABI, MANA_ABI } from "./auth-relay-abis";

export {
  collectionFactories,
  isDecentralandCollection,
  trustedRpc,
  type RpcCall,
} from "@/data/lib/creators/chain/collectionFactories";

export const POLYGON = 137;
export const AMOY = 80002;

const RPC_NETWORKS: Readonly<Record<number, string>> = { [POLYGON]: "polygon", [AMOY]: "amoy" };

/**
 * The chain a site relays meta-transactions on, as upstream's environments do: Amoy on the development environment
 * (decentraland.zone), Polygon everywhere else, staging and dcl.dev included.
 */
export function relayChainFor(host: string): number {
  const hostname = host.replace(/:\d+$/, "").toLowerCase();
  return hostname === "decentraland.zone" || hostname.endsWith(".decentraland.zone") ? AMOY : POLYGON;
}

/** A Decentraland contract a call may be relayed to: its deployment, with the whole ABI the call is read against. */
export type RelayContract = ContractData & { kind: "mana" | "collection"; address: `0x${string}` };

/**
 * The answer to "is this address a Decentraland contract on this chain". Three-valued on purpose: a collection lookup
 * that fails is not a "no", and reading it as one would hand Polygon calldata to the wallet as a transaction on whatever
 * chain it is on.
 */
export type ContractResolution =
  | { status: "found"; contract: RelayContract }
  | { status: "not_found" }
  | { status: "unavailable" };

/** A call read against a contract's ABI, and proved to encode back to the same bytes. */
export type DecodedCall = {
  functionName: string;
  args: readonly unknown[];
  /** The ABI names of the inputs, aligned with `args`. */
  argNames: readonly string[];
  /** The function runs calldata it is handed (or takes a value): its arguments don't say what it does. */
  forwardsCall: boolean;
};

// The functions that run calldata they are given rather than an action of their own. Of the two ABIs here, only
// `executeMetaTransaction` (payable on both): a request that asks for one is a meta-transaction inside a transaction,
// whose inner call the page can't review.
const FORWARDING_FUNCTIONS: ReadonlySet<string> = new Set(["executeMetaTransaction"]);


function lower(address: string): `0x${string}` {
  return address.toLowerCase() as `0x${string}`;
}

/** MANA on `chainId`, with its whole ABI; null where the registry has none. */
export function manaContract(chainId: number): RelayContract | null {
  if (!RPC_NETWORKS[chainId]) return null;
  try {
    const mana = getContract(ContractName.MANAToken, chainId);
    return { ...mana, abi: MANA_ABI, address: lower(mana.address), kind: "mana" };
  } catch {
    return null;
  }
}

function collectionContract(address: string, chainId: number): RelayContract | null {
  try {
    const collection = getCollectionContract(chainId, address);
    return { ...collection, abi: COLLECTION_ABI, address: lower(address), kind: "collection" };
  } catch {
    return null;
  }
}




export type CollectionLookup = (address: string, chainId: number) => Promise<boolean>;

/**
 * Whether `address` is a Decentraland contract a call may be relayed to on `chainId`: MANA, then a collection one of the
 * factories deployed. A lookup that fails resolves to `unavailable`, never to `not_found`.
 */
export async function resolveRelayContract(
  address: string,
  chainId: number,
  isCollection: CollectionLookup,
): Promise<ContractResolution> {
  const mana = manaContract(chainId);
  if (mana && mana.address === address.toLowerCase()) return { status: "found", contract: mana };
  const collection = collectionContract(address, chainId);
  if (!collection) return { status: "not_found" };
  try {
    return (await isCollection(address, chainId)) ? { status: "found", contract: collection } : { status: "not_found" };
  } catch {
    return { status: "unavailable" };
  }
}

function isAbiFunction(item: Abi[number]): item is AbiFunction {
  return item.type === "function";
}

const CALLDATA_RE = /^0x([0-9a-fA-F]{2})*$/;

/**
 * Reads `data` against the ABI and proves the reading exact: the arguments are encoded again and must give back the
 * input byte for byte. viem alone accepts trailing bytes, extra words and dirty address padding, any of which would let
 * calldata that reads as one call run as another; its encoder also range-checks every word. Null for anything that is
 * not a canonical call to a function the ABI declares.
 */
export function decodeCanonicalCall(abi: Abi, data: string): DecodedCall | null {
  if (!CALLDATA_RE.test(data)) return null;
  const normalized = `0x${data.slice(2).toLowerCase()}` as `0x${string}`;
  const selector = normalized.slice(0, 10);
  const item = abi.find(
    (candidate): candidate is AbiFunction => isAbiFunction(candidate) && toFunctionSelector(candidate) === selector,
  );
  if (!item) return null;
  try {
    const { args } = decodeFunctionData({ abi: [item], data: normalized });
    const encoded = encodeFunctionData({ abi: [item], functionName: item.name, args } as Parameters<
      typeof encodeFunctionData
    >[0]);
    if (encoded.toLowerCase() !== normalized) return null;
    return {
      functionName: item.name,
      args: args ?? [],
      argNames: item.inputs.map((input) => input.name ?? ""),
      forwardsCall: item.stateMutability === "payable" || FORWARDING_FUNCTIONS.has(item.name),
    };
  } catch {
    return null;
  }
}
