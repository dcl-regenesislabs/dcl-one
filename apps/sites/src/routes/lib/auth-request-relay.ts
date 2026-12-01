// from: auth@e081cc6:src/components/Pages/RequestPage/RequestPage.tsx (the relayed branch of the approval: the reviewed
//       contract at the address the request calls, sendMetaTransaction through META_TRANSACTION_SERVER_URL/v1),
//       src/shared/auth/signerBoundProvider.ts (the reviewed signer, checked again before the signature).
// decentraland/auth is Apache-2.0.
// Sends a reviewed relayed call: the reviewing account signs the MetaTransaction and Decentraland's relayer submits it,
// paying the gas. The signature is asked for the reviewed bytes only, and the nonce and the account's code are read on
// the relay chain through Decentraland's RPC, not the wallet's, which may be on another chain.
import type { Eip1193Provider } from "@/data/lib/auth/wallet";
import { sendMetaTransaction } from "@/data/lib/creators/chain/metaTransaction";

import type { RpcCall } from "./auth-relay-contracts";
import type { TransactionRoute } from "./auth-request-route";

/** The node's own relayer (transactions-api), on the page's origin. */
export const RELAYER_URL = "/transactions-api/v1";

/**
 * How long the relayer has to answer a posted call before its outcome is unknown. The node's relay waits up to two
 * minutes for its relayer to broadcast (150 status checks, 800 ms apart), and answers then: this leaves it room.
 */
export const RELAY_POST_DEADLINE_MS = 150_000;

export type RelayDeps = {
  /** The reviewing account's provider: a browser wallet, or the page's own signer for an email or social account. */
  provider: Eip1193Provider;
  rpc: RpcCall;
  /** Checked right before the signature: throws when the review no longer holds (expired, replaced, another account). */
  beforeSign: () => void | Promise<void>;
  /**
   * Run once the signature is in hand, before the signed call goes to the relayer: throws, or rejects, to keep it from
   * being sent (the approval was cancelled, or another page submitted the request). The post follows in the same turn
   * it settles; from then on the call is submitted and may land whatever happens next, so nothing can take it back.
   */
  onSigned?: () => void | Promise<void>;
  relayerUrl?: string;
  /** The relayer's deadline to answer, from the post (RELAY_POST_DEADLINE_MS). */
  postTimeoutMs?: number;
};

const UINT256_WORD_RE = /^0x[0-9a-fA-F]{64}$/;

/**
 * The account's nonce as `getNonce` answered it: exactly one ABI-encoded uint256 word, read as an integer. The relay
 * helper signs it as a JSON number, so a value a JavaScript number can't hold exactly is refused rather than signed
 * rounded; an empty or short answer is no nonce at all (the helper would have read it as zero).
 */
export function exactNonceWord(result: unknown): `0x${string}` {
  if (typeof result !== "string" || !UINT256_WORD_RE.test(result)) {
    throw new Error("The contract gave no nonce for this account");
  }
  if (BigInt(result) > BigInt(Number.MAX_SAFE_INTEGER)) {
    throw new Error("This account's nonce is too large to sign exactly");
  }
  return result as `0x${string}`;
}

/** Relays the reviewed call for `account`. Resolves with the relayed transaction's hash. */
export async function relayReviewedCall(
  route: Extract<TransactionRoute, { kind: "relayed" }>,
  account: string,
  deps: RelayDeps,
): Promise<string> {
  const chainId = route.contract.chainId;
  return sendMetaTransaction(
    {
      code: async (address) => String(await deps.rpc(chainId, "eth_getCode", [address, "latest"])),
      signTypedData: async (address, typedData) => {
        await deps.beforeSign();
        const signature = String(await deps.provider.request({ method: "eth_signTypedData_v4", params: [address, typedData] }));
        // The helper posts the call as soon as this resolves, with no wait in between.
        await deps.onSigned?.();
        return signature;
      },
    },
    account,
    // The helper's only `eth_call` is `getNonce(account)`.
    async ({ data, to }) => exactNonceWord(await deps.rpc(chainId, "eth_call", [{ to, data }, "latest"])),
    route.data,
    route.contract,
    deps.relayerUrl ?? RELAYER_URL,
    { postTimeoutMs: deps.postTimeoutMs ?? RELAY_POST_DEADLINE_MS },
  );
}
