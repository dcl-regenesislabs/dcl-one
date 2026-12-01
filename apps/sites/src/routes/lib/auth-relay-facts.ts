// What a relayed call does, as the card states it before anything is signed: read from the decoded call alone (the
// reviewed bytes), never from the request's other fields. One fact per row, addresses in full.
import { formatEther } from "viem";

import type { TransactionRoute } from "./auth-request-route";

export type RelayedFact = { label: string; value: string };

const CHAIN_NAMES: Readonly<Record<number, string>> = { 137: "Polygon", 80002: "Polygon Amoy" };

export function chainName(chainId: number): string {
  return CHAIN_NAMES[chainId] ?? `chain ${chainId}`;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.toLowerCase() : typeof value === "bigint" ? value.toString() : String(value);
}

/** The rows of a relayed call: the function, the contract, who receives what, the chain, and who pays the fee. */
export function relayedFacts(route: Extract<TransactionRoute, { kind: "relayed" }>): RelayedFact[] {
  const { contract, call } = route;
  const rows: RelayedFact[] = [{ label: "Function", value: call.functionName }];
  if (contract.kind === "mana") {
    const [recipient, amount] = call.args;
    rows.push(
      { label: "Contract", value: `MANA ${contract.address}` },
      { label: "Recipient", value: text(recipient) },
      { label: "Amount", value: typeof amount === "bigint" ? `${formatEther(amount)} MANA` : text(amount) },
    );
  } else {
    const [from, recipient, tokenId] = call.args;
    rows.push(
      { label: "Contract", value: `Decentraland collection ${contract.address}` },
      { label: "From", value: text(from) },
      { label: "Recipient", value: text(recipient) },
      { label: "Token", value: `#${text(tokenId)}` },
    );
  }
  rows.push(
    { label: "Network", value: chainName(contract.chainId) },
    { label: "Network fee", value: "Paid by Decentraland" },
  );
  return rows;
}
