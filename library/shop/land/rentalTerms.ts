// from: marketplace@f3956826:webapp/src/modules/rental/{utils,sagas,types,actions}.ts,
// webapp/src/modules/vendor/decentraland/rentals/{api,utils}.ts
// Copyright 2020 Metaverse Holdings Ltd. Licensed under the Apache License, Version 2.0.

import type { RentalListing } from "@catalyst-api/market/RentalListing";
import type { RentalListingPeriod } from "@catalyst-api/market/RentalListingPeriod";
import { landNetwork } from "./contracts";

export type { RentalListing, RentalListingPeriod };

export type RentalStatus = "open" | "cancelled" | "executed" | "claimed";

export enum PeriodOption {
  ONE_DAY = "one_day",
  ONE_WEEK = "one_week",
  ONE_MONTH = "one_month",
  TWO_MONTHS = "two_months",
  QUARTER_YEAR = "quarter_year",
  HALF_YEAR = "half_year",
  ONE_YEAR = "one_year",
}

export const daysByPeriod: Record<PeriodOption, number> = {
  [PeriodOption.ONE_DAY]: 1,
  [PeriodOption.ONE_WEEK]: 7,
  [PeriodOption.ONE_MONTH]: 30,
  [PeriodOption.TWO_MONTHS]: 60,
  [PeriodOption.QUARTER_YEAR]: 90,
  [PeriodOption.HALF_YEAR]: 180,
  [PeriodOption.ONE_YEAR]: 365,
};

export const PERIOD_OPTIONS: readonly PeriodOption[] = Object.values(PeriodOption);

export const periodsByDays: Record<number, PeriodOption> = Object.fromEntries(
  PERIOD_OPTIONS.map((p) => [daysByPeriod[p], p]),
) as Record<number, PeriodOption>;

export const PERIOD_LABEL: Record<PeriodOption, string> = {
  [PeriodOption.ONE_DAY]: "1 day",
  [PeriodOption.ONE_WEEK]: "7 days",
  [PeriodOption.ONE_MONTH]: "30 days",
  [PeriodOption.TWO_MONTHS]: "60 days",
  [PeriodOption.QUARTER_YEAR]: "90 days",
  [PeriodOption.HALF_YEAR]: "180 days",
  [PeriodOption.ONE_YEAR]: "365 days",
};

/** Upstream's `RENTAL_MIN_PRICE`: a day of LAND costs at least one MANA. */
export const RENTAL_MIN_PRICE_MANA = 1;
const DAY_MS = 86_400_000;

export function maxPriceOfPeriods(rental: { periods: readonly RentalListingPeriod[] }): string {
  return rental.periods.reduce((max, p) => (BigInt(max) >= BigInt(p.pricePerDay) ? max : p.pricePerDay), "0");
}

/** The MANA a period costs in total: its price per day times its days. */
export function pricePerRent(period: RentalListingPeriod): bigint {
  return BigInt(period.pricePerDay) * BigInt(period.maxDays);
}

export function sortPeriods(periods: readonly RentalListingPeriod[]): RentalListingPeriod[] {
  return [...periods].sort((a, b) => a.minDays - b.minDays);
}

export const isRentalOpen = (r: RentalListing | null | undefined): boolean => !!r && r.status === "open";
export const isRentalExecuted = (r: RentalListing | null | undefined): boolean => !!r && r.status === "executed";
export const isRentalCancelled = (r: RentalListing | null | undefined): boolean => !!r && r.status === "cancelled";

/** When a started rental ends; null before it starts. `startedAt` is epoch ms. */
export function rentalEndDate(rental: RentalListing): Date | null {
  return rental.startedAt && rental.rentedDays ? new Date(rental.startedAt + rental.rentedDays * DAY_MS) : null;
}

export function hasRentalEnded(rental: RentalListing, now: number = Date.now()): boolean {
  const end = rentalEndDate(rental);
  return end ? end.getTime() <= now : false;
}

export function canCreateANewRental(rental: RentalListing | null, now: number = Date.now()): boolean {
  return rental === null || isRentalCancelled(rental) || (isRentalExecuted(rental) && hasRentalEnded(rental, now));
}

const same = (a: string | null | undefined, b: string | null | undefined) => !!a && !!b && a.toLowerCase() === b.toLowerCase();

export type RentalAsset = { chainId: number; contractAddress: string; tokenId: string; owner: string };

/**
 * The lessor can take the LAND back: an executed rental whose time is over, or an open/cancelled
 * listing whose asset still sits in the Rentals contract from a past rental.
 */
export function canBeClaimed(userAddress: string, rental: RentalListing, asset: RentalAsset, now: number = Date.now()): boolean {
  if (same(userAddress, asset.owner)) return false;
  if (rental.status === "executed") return hasRentalEnded(rental, now);
  if ((isRentalOpen(rental) || isRentalCancelled(rental)) && same(userAddress, rental.lessor)) {
    return same(landNetwork(asset.chainId).rentals, asset.owner);
  }
  return false;
}

/** Transfers, sales and bids are locked while rented or while the LAND waits to be claimed back. */
export function isLandLocked(userAddress: string, rental: RentalListing, asset: RentalAsset, now: number = Date.now()): boolean {
  return rental.status === "executed" || canBeClaimed(userAddress, rental, asset, now);
}

/** The Rentals contract holds the LAND: rented now, or back from a rental and not claimed yet. */
export function isHeldByRentals(asset: Pick<RentalAsset, "chainId" | "owner">): boolean {
  try {
    return same(landNetwork(asset.chainId).rentals, asset.owner);
  } catch {
    return false;
  }
}

/** The owner of a LAND in a rental is its lessor while the Rentals contract holds it. */
export function isOwnedBy(asset: RentalAsset, address: string | null | undefined, rental?: RentalListing | null): boolean {
  if (!address) return false;
  if (same(asset.owner, address)) return true;
  return !!rental && same(rental.lessor, address) && same(landNetwork(asset.chainId).rentals, asset.owner);
}
