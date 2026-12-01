// from: auth@e081cc6:src/components/Pages/RequestPage/classifyRequest.ts (classifyTransaction),
//       src/shared/auth/errors.ts (MalformedTransactionRequestError, ContractLookupUnavailableError).
// decentraland/auth is Apache-2.0.
// Where a request's transaction goes, decided once when the request is reviewed and never again at approval: relayed
// through Decentraland, or handed to the wallet, as every transaction to any other contract is. The page relays the
// calls the Explorer's tips and gifts send, and nothing else: a MANA `transfer`, or a collection's `transferFrom` or
// `safeTransferFrom` with no data, on the chain this site relays on. Any other request to those contracts is refused,
// never handed to the wallet: the same address on the wallet's chain is not that contract.
import { RPC_INVALID_PARAMS, buildTransactionParams, type RequestRejection } from "./auth-request-params";
import {
  decodeCanonicalCall,
  resolveRelayContract,
  type CollectionLookup,
  type DecodedCall,
  type RelayContract,
} from "./auth-relay-contracts";

export type TransactionRoute =
  | { kind: "wallet" }
  | {
      kind: "relayed";
      contract: RelayContract;
      call: DecodedCall;
      /** The reviewed call: what is relayed, never a fresh reading of the request. */
      to: `0x${string}`;
      data: `0x${string}`;
    };

/** The functions the page relays, per contract: the ones the Explorer's tips and gifts call. */
export const RELAYED_FUNCTIONS: Readonly<Record<RelayContract["kind"], ReadonlySet<string>>> = {
  mana: new Set(["transfer"]),
  collection: new Set(["transferFrom", "safeTransferFrom"]),
};

/** A transaction to one of the contracts the page relays that the page won't send: refused, and the app is told. */
export class RefusedDecentralandCall extends Error {
  readonly rejection: RequestRejection;
  constructor(kind: "malformed_transaction" | "malformed_signature" | "unrelayed_call" | "wrong_chain", message: string) {
    super(message);
    this.name = "RefusedDecentralandCall";
    this.rejection = { code: RPC_INVALID_PARAMS, kind, message };
  }
}

/** Decentraland's RPC couldn't say whether the target is one of its contracts: nothing is decided, and it can be retried. */
export class ContractLookupUnavailable extends Error {
  constructor(readonly address: string) {
    super(`Could not verify whether ${address} is a Decentraland contract`);
    this.name = "ContractLookupUnavailable";
  }
}

export type RouteContext = {
  /** The chain this site relays meta-transactions on (relayChainFor): the only chain a relayed call runs on. */
  relayChainId: number;
  isCollection: CollectionLookup;
};

const malformed = (reason: string) =>
  new RefusedDecentralandCall(
    "malformed_transaction",
    `The "eth_sendTransaction" transaction parameters are malformed: ${reason}`,
  );

/** The chain a request's transaction names, if it names one: a hex or decimal quantity. Throws on anything else. */
function requestedChain(transaction: unknown): number | null {
  const raw = (transaction as Record<string, unknown>).chainId;
  if (raw === undefined) return null;
  let parsed: number | null = null;
  if (typeof raw === "number") parsed = raw;
  else if (typeof raw === "string" && /^0x[0-9a-f]{1,16}$/i.test(raw)) parsed = parseInt(raw, 16);
  else if (typeof raw === "string" && /^[1-9]\d{0,15}$/.test(raw)) parsed = Number(raw);
  if (parsed === null || !Number.isSafeInteger(parsed) || parsed <= 0) throw malformed('"chainId" must be a chain id');
  return parsed;
}

/**
 * Where a validated `eth_sendTransaction` goes. A transaction to MANA or to a collection one of the factories deployed,
 * on the relay chain, is relayed when it is one of the relayed calls, canonical and carrying no value, and refused with
 * {@link RefusedDecentralandCall} otherwise: another function, a malformed or value-carrying call, or a request naming
 * another chain. Every other transaction goes to the wallet. Throws {@link ContractLookupUnavailable} when the
 * collection lookup couldn't answer.
 *
 * Unlike upstream, which reads the wallet's chain first, the target is judged on the relay chain alone: neither MANA's
 * Polygon address nor a factory collection is a Decentraland contract on Ethereum, so the wallet's chain can't change the
 * answer for the two contracts recognized here.
 */
export async function routeTransaction(params: unknown[], context: RouteContext): Promise<TransactionRoute> {
  const [{ to, data, value }] = buildTransactionParams(params);
  // Looked up whatever the calldata: a plain transfer of value to MANA or a collection is refused like any other request
  // the page won't send to them. An ordinary transfer to any other address still goes to the wallet.
  const resolution = await resolveRelayContract(to, context.relayChainId, context.isCollection);
  if (resolution.status === "unavailable") throw new ContractLookupUnavailable(to);
  if (resolution.status === "not_found") return { kind: "wallet" };

  const { contract } = resolution;
  const name = contract.kind === "mana" ? "MANA" : "collection";
  const chain = requestedChain(params[0]);
  if (chain !== null && chain !== context.relayChainId) {
    throw new RefusedDecentralandCall(
      "wrong_chain",
      `The "eth_sendTransaction" request is for chain ${chain}, but this site sends Decentraland calls on chain ${context.relayChainId}`,
    );
  }
  if (BigInt(value) !== 0n) throw malformed(`a call to the Decentraland ${name} contract cannot carry a value`);
  const unrelayed = (what: string) =>
    new RefusedDecentralandCall(
      "unrelayed_call",
      `The "eth_sendTransaction" request ${what} the Decentraland ${name} contract, which this page doesn't send: it only sends a MANA tip (transfer) or a gift (transferFrom, safeTransferFrom)`,
    );
  if (data === "0x") throw unrelayed("sends no call to");
  const call = decodeCanonicalCall(contract.abi, data);
  if (!call) throw malformed(`the calldata is not a call the Decentraland ${name} contract declares`);
  if (!RELAYED_FUNCTIONS[contract.kind].has(call.functionName) || call.forwardsCall) {
    throw unrelayed(`calls ${call.functionName} on`);
  }
  // A safe transfer hands its recipient the data it carries; a gift carries none.
  if (call.functionName === "safeTransferFrom" && call.args.length === 4 && call.args[3] !== "0x") {
    throw unrelayed("calls safeTransferFrom with data on");
  }
  return { kind: "relayed", contract, call, to: contract.address, data: data as `0x${string}` };
}
