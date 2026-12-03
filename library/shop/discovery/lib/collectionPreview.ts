import { fetchCollectionItems, type Opts } from "../api";

/** The card and search suggestion share the first four items and their cache lifetime. */
export function collectionPreviewQuery(contractAddress: string, options: (signal: AbortSignal) => Opts) {
  return {
    key: ["collection-preview", contractAddress],
    read: (signal: AbortSignal) => fetchCollectionItems(contractAddress, { first: 4 }, options(signal)),
    staleMs: 5 * 60_000,
  };
}
