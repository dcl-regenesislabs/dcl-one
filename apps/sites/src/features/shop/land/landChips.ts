import type { ShopFilterChip } from "@dcl/one-ui";
import type { LandFilters } from "@shop/land/api";
import { daysByPeriod, PERIOD_LABEL, PERIOD_OPTIONS } from "@shop/land/rentalTerms";

const STATUS_CHIP: Record<LandFilters["status"], string | null> = { all: null, sale: "Available to buy", rent: "Available to rent", unlisted: "Not for sale" };

const n = (v: string) => Number(v).toLocaleString("en-US");

/** "100 to 2,000 MANA", "from 100 MANA", "up to 2,000 MANA"; null without bounds. `unit` may be a pair, singular
 * then plural, for a single bound of exactly 1 ("at least 1 parcel from a plaza"). */
function rangeText(min: string, max: string, unit: string | readonly [string, string], from = "from"): string | null {
  const [one, many] = typeof unit === "string" ? [unit, unit] : unit;
  const of = (v: string) => (Number(v) === 1 ? one : many);
  if (min && max) return `${n(min)} to ${n(max)} ${many}`;
  if (min) return `${from} ${n(min)} ${of(min)}`;
  if (max) return `up to ${n(max)} ${of(max)}`;
  return null;
}

const capitalized = (text: string | null) => (text ? text.charAt(0).toUpperCase() + text.slice(1) : null);

/**
 * What "Clear all" resets: every filter a chip stands for. The search, the sort (while it suits the status) and
 * the owner scope are the query's context, so they stay.
 */
export const LAND_CHIP_RESET: Partial<LandFilters> = {
  status: "all",
  category: "land",
  minPrice: "",
  maxPrice: "",
  minEstateSize: "",
  maxEstateSize: "",
  adjacentToRoad: false,
  minDistanceToPlaza: "",
  maxDistanceToPlaza: "",
  rentalDays: [],
};

/** The results bar's chips (Figma `filter-chip`): one per active filter, each removing only its own. */
export function landChips(f: LandFilters, remove: (patch: Partial<LandFilters>) => void): ShopFilterChip[] {
  const chips: ShopFilterChip[] = [];
  const status = STATUS_CHIP[f.status];
  if (status) chips.push({ key: "status", label: status, onRemove: () => remove({ status: "all" }) });
  if (f.category !== "land") chips.push({ key: "category", label: f.category === "parcel" ? "Parcels" : "Estates", onRemove: () => remove({ category: "land" }) });
  const price = f.status === "unlisted" ? null : capitalized(rangeText(f.minPrice, f.maxPrice, f.status === "rent" ? "MANA per day" : "MANA"));
  if (price) chips.push({ key: "price", label: price, onRemove: () => remove({ minPrice: "", maxPrice: "" }) });
  if (f.status === "rent") {
    for (const p of PERIOD_OPTIONS) {
      const days = daysByPeriod[p];
      if (f.rentalDays.includes(days)) chips.push({ key: `period-${days}`, label: PERIOD_LABEL[p], onRemove: () => remove({ rentalDays: f.rentalDays.filter((d) => d !== days) }) });
    }
  }
  const size = f.category === "parcel" ? null : rangeText(f.minEstateSize, f.maxEstateSize, ["parcel", "parcels"]);
  if (size) chips.push({ key: "size", label: `Estate size: ${size}`, onRemove: () => remove({ minEstateSize: "", maxEstateSize: "" }) });
  if (f.adjacentToRoad) chips.push({ key: "road", label: "Adjacent to road", onRemove: () => remove({ adjacentToRoad: false }) });
  const plaza = capitalized(rangeText(f.minDistanceToPlaza, f.maxDistanceToPlaza, ["parcel from a plaza", "parcels from a plaza"], "at least"));
  if (plaza) chips.push({ key: "plaza", label: plaza, onRemove: () => remove({ minDistanceToPlaza: "", maxDistanceToPlaza: "" }) });
  return chips;
}
