import type { CreatorFundPlace } from '/shared/types/creator-fund';

import type { LocationMetrics } from '/@/lib/metricsApi';

type Located = Pick<CreatorFundPlace, 'world' | 'world_name' | 'base_position'>;

/** A place as the leaderboard and the jump-in button need it. */
export type PlaceRef = Located & Pick<CreatorFundPlace, 'title' | 'image'>;

/** Formats a USDC amount, whole or to the cent: `22`, `1,842.50`, `0.05`. */
export const formatUsdc = (amount: number, locale: string) =>
  new Intl.NumberFormat(
    locale,
    Number.isInteger(amount)
      ? { maximumFractionDigits: 0 }
      : { minimumFractionDigits: 2, maximumFractionDigits: 2 },
  ).format(amount);

/** An integer with grouping, as `1,234`. */
export const formatCount = (value: number, locale: string) =>
  new Intl.NumberFormat(locale, { maximumFractionDigits: 0 }).format(value);

/** A 0–1 ratio as `10.2%`. */
export const formatRatio = (value: number, locale: string) =>
  new Intl.NumberFormat(locale, { style: 'percent', maximumFractionDigits: 1 }).format(value);

/** A date as `Oct 30, 2026`. */
export const formatDate = (iso: string, locale: string) =>
  new Intl.DateTimeFormat(locale, { dateStyle: 'medium' }).format(new Date(iso));

/** A timestamp's time of day as `3:24 PM`, in the local time zone. */
export const formatTime = (iso: string, locale: string) =>
  new Intl.DateTimeFormat(locale, { timeStyle: 'short' }).format(new Date(iso));

/**
 * Where a place is: Genesis City coordinates as `23,-14`, a World's name, or, in a World of more
 * than one scene, `world - x,y`.
 * @param scenesInWorld - the World's scene count, when known.
 */
export const placeLocation = (place: Located, scenesInWorld = 0) => {
  if (!place.world || !place.world_name) return place.base_position;
  return scenesInWorld > 1 ? `${place.world_name} - ${place.base_position}` : place.world_name;
};

/** A place's title, or its location when Places has none. */
export const placeTitle = (place: Located & Pick<CreatorFundPlace, 'title'>) =>
  place.title ?? placeLocation(place);

/** The jump-in target for a place. */
export const jumpInLocation = (place: Located) => {
  const [x, y] = place.base_position.split(',').map(Number);
  return { world: place.world ? (place.world_name ?? undefined) : undefined, x, y };
};

/** A metric's whole-population value (series `all`, or the single series), or `null` when absent. */
export const metricValue = (location: LocationMetrics | undefined, name: string) =>
  location?.metrics[name]?.find(row => row.series === 'all' || row.series === null)?.value ?? null;

/**
 * A place's total playtime over the last 30 days, in seconds, AFK time included; `null` when
 * either input is absent.
 *
 * The analytics API exports no total, but `avg_playtime_seconds_30d` averages over exactly the
 * visits `unique_visits_30d` counts, so their product is the sum.
 */
export const totalPlaytimeSeconds30d = (location: LocationMetrics | undefined) => {
  const average = metricValue(location, 'avg_playtime_seconds_30d');
  const visits = metricValue(location, 'unique_visits_30d');
  return average === null || visits === null ? null : average * visits;
};
