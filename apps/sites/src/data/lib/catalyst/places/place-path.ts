import type { Place } from "../schema";

/** A place page's path: a World by its lowercased name, a parcel place or a World scene by its id. */
export function placeHref(place: Pick<Place, "id" | "world" | "world_name">): string {
  const world = place.world ? place.world_name?.toLowerCase() : undefined;
  return world ? `/places/world/${encodeURIComponent(world)}` : `/places/${encodeURIComponent(place.id)}`;
}
