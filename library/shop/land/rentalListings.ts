// from: marketplace@f3956826:webapp/src/modules/rental/{utils,sagas,types,actions}.ts,
// webapp/src/modules/vendor/decentraland/rentals/{api,utils}.ts
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.

import type { ShopClient } from "../api/shop";
import type { RentalListing, RentalStatus } from "./rentalTerms";

type Envelope<T> = { ok?: boolean; data?: T; message?: string; error?: string };

export function unwrapRentalResponse<T>(body: unknown): T {
  const env = body as Envelope<T> | null;
  if (env && typeof env === "object" && "ok" in env) {
    if (env.ok && env.data !== undefined) return env.data;
    throw new Error(env.message ?? env.error ?? "The rentals service refused the request.");
  }
  return body as T;
}

export type RentalListingsQuery = {
  nftIds?: string[];
  lessor?: string;
  tenant?: string;
  tokenId?: string;
  contractAddresses?: string[];
  status?: RentalStatus[];
  category?: "parcel" | "estate";
  rentalDays?: number[];
  sortBy?: string;
  sortDirection?: "asc" | "desc";
  page?: number;
  /** Rows to skip: what the rentals service pages by. */
  offset?: number;
  limit?: number;
  /** Every rental of each LAND, not only its newest. */
  history?: boolean;
};

export async function fetchRentalListings(
  query: RentalListingsQuery,
  { client, signal }: { client: ShopClient; signal?: AbortSignal },
): Promise<{ results: RentalListing[]; total: number }> {
  const body = await client.rentals.listings<unknown>(query, { signal });
  const data = unwrapRentalResponse<{ results?: RentalListing[]; total?: number }>(body);
  return { results: data.results ?? [], total: data.total ?? 0 };
}

export async function fetchRentalListingPrices(
  filters: RentalListingsQuery & { minEstateSize?: number; maxEstateSize?: number; minDistanceToPlaza?: number; maxDistanceToPlaza?: number; adjacentToRoad?: boolean },
  { client, signal }: { client: ShopClient; signal?: AbortSignal },
): Promise<Record<string, number>> {
  return unwrapRentalResponse<Record<string, number>>(await client.rentals.prices<unknown>(filters, { signal }));
}
