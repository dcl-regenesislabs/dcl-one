// from: shop@94584a5c:app/src/lib/issue.ts
// "Issue copies": the creator mints fresh copies of their own published item to wallets, the builder's
// MintItemsModal flow. `ERC721CollectionV2.issueTokens(beneficiaries, itemIds)` mints one token per entry,
// so N copies to one address repeats it N times in the two aligned arrays. The creator is always a minter
// of their own collection. Gasless through the relay; a pending relay is never re-sent directly (it may
// still mint, and a second call would mint twice).

import { buildIssueArgs, type IssueEntry } from "@shop/market/issueBatch";
import type { ReviewToken } from "@shop/model/review";
import { encodeFunctionData } from "viem";

import type { Eip1193Provider } from "@web-core/auth/eip1193";
import type { ChainId } from "@shop/model/chain";
import { COLLECTION_V2_ABI, collectionV2 } from "@shop/market/lib/contracts";
import { MetaTransactionError, sendMetaTransaction } from "@ui/shop/market/lib/metaTx";
import { declined, isTxPending, sendCall, waitForReceipt, type WaitOptions } from "@ui/shop/market/lib/tx";

/** Upstream `issueTokens`: one batch, gasless first; resolves with the confirmed hash. */
export async function issueTokens(opts: {
  provider: Eip1193Provider;
  /** The confirmation this is for (`@shop/model/review`): read right before each wallet or relay action. */
  review: ReviewToken;
  contractAddress: string;
  chainId: ChainId;
  entries: IssueEntry[];
  itemId: string;
  gasless?: boolean;
  wait?: WaitOptions;
}): Promise<string> {
  const { beneficiaries, itemIds } = buildIssueArgs(opts.entries, opts.itemId);
  if (beneficiaries.length === 0) throw new Error("No copies to issue");
  const args = [beneficiaries as `0x${string}`[], itemIds.map((id) => BigInt(id))] as const;
  if (opts.gasless !== false) {
    try {
      const hash = await sendMetaTransaction({
        provider: opts.provider,
        review: opts.review,
        contract: collectionV2(opts.chainId, opts.contractAddress),
        kind: "collection",
        functionData: encodeFunctionData({ abi: COLLECTION_V2_ABI, functionName: "issueTokens", args }),
      });
      return await waitForReceipt(opts.chainId, hash, "The mint", opts.wait);
    } catch (e) {
      if (declined(e) || isTxPending(e) || !(e instanceof MetaTransactionError)) throw e;
    }
  }
  const hash = await sendCall(opts.provider, { review: opts.review, chainId: opts.chainId, to: opts.contractAddress, abi: COLLECTION_V2_ABI, functionName: "issueTokens", args });
  return waitForReceipt(opts.chainId, hash, "The mint", opts.wait);
}
