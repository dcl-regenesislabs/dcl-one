import type { z } from "zod";

import { reportSchemaDrift } from "./schema-drift";
export { reportSchemaDrift } from "./schema-drift";
import {
  CategoryOutSchema,
  PlaceRowSchema,
} from "./generated-schemas/places";

type PlaceRow = z.infer<typeof PlaceRowSchema>;
type CategoryOut = z.infer<typeof CategoryOutSchema>;

export type Place = {
  id: string;
  title: string | null;
  description: string | null;
  image: string | null;
  owner: string | null;
  positions: string[];
  base_position: string;
  updated_at: string | null;
  created_at: string | null;
  contact_name: string | null;
  categories: string[];
  highlighted: boolean;
  highlighted_image: string | null;
  user_count: number | null;
  user_visits: number;
  favorites: number;
  likes: number;
  like_rate: number | null;
  world: boolean;
  world_name: string | null;
  /** The creator the place is served with (destinations only). */
  creator_address?: string | null;
  /** An event runs here now (destinations with `with_live_events`). */
  live?: boolean;
  live_event_name?: string | null;
};

export type Category = {
  name: string;
  count: number;
  i18n: { en: string | null };
};

export type Envelope<T> = { ok: boolean; data: T; total: number };

function normalizePlace(row: PlaceRow): Place {
  return {
    id: row.id,
    title: row.title,
    description: row.description,
    image: row.image,
    owner: row.owner,
    positions: row.positions,
    base_position: row.base_position,
    updated_at: row.updated_at,
    created_at: row.created_at,
    contact_name: row.contact_name,
    categories: row.categories,
    highlighted: row.highlighted,
    highlighted_image: row.highlighted_image,
    user_count: row.user_count,
    user_visits: row.user_visits,
    favorites: row.favorites,
    likes: row.likes,
    like_rate: row.like_rate,
    live: row.live,
    live_event_name: row.live_event_name,
    world: row.world,
    world_name: row.world_name,
  };
}

function normalizeCategory(c: CategoryOut): Category {
  return {
    name: c.name,
    count: c.count,
    i18n: { en: c.i18n.en },
  };
}

// Older peers omit these additive fields (the moderation flag, the places
// table's `textsearch`). Keep the generated current contract strict, while
// accepting their otherwise valid public place records.
const CompatiblePlaceRowSchema = PlaceRowSchema.extend({
  exclude_from_ranking: PlaceRowSchema.shape.exclude_from_ranking.default(false),
  textsearch: PlaceRowSchema.shape.textsearch.default(null),
});

export function parsePlace(raw: unknown): Place | null {
  const r = CompatiblePlaceRowSchema.safeParse(raw);
  if (r.success) return normalizePlace(r.data);
  reportSchemaDrift("Place", r.error.issues);
  return null;
}

export function parsePlaces(raw: unknown[]): Place[] {
  return (raw ?? []).map(parsePlace).filter((p): p is Place => p !== null);
}

export function parseCategory(raw: unknown): Category | null {
  const r = CategoryOutSchema.safeParse(raw);
  if (r.success) return normalizeCategory(r.data);
  reportSchemaDrift("Category", r.error.issues);
  return null;
}

const CATEGORY_I18N_EN: Record<string, string> = {
  poi: "\u{1F4CD} Point of Interest",
  featured: "\u{2728} Featured",
  art: "\u{1F3A8} Art",
  game: "\u{1F3AE} Game",
  casino: "\u{2663}\u{FE0F} Casino",
  social: "\u{1F465} Social",
  music: "\u{1F3B5} Music",
  fashion: "\u{1F460} Fashion",
  crypto: "\u{1FA99} Crypto",
  education: "\u{1F4DA} Education",
  shop: "\u{1F6CD}\u{FE0F} Shop",
  business: "\u{1F3E2} Business",
  sports: "\u{26BD}\u{FE0F} Sports",
  parkour: "\u{1F3C3} Parkour",
};

export function categoryI18nEn(name: string): string | null {
  return CATEGORY_I18N_EN[name] ?? null;
}
