import type { DiscoverPlace } from './placesApi'

export function placeAnalytics(place: DiscoverPlace): Record<string, unknown> {
  return {
    place_id: place.id,
    place_name: place.title,
    place_coords: place.world_name?.trim() ? place.world_name : (place.base_position ?? place.positions[0] ?? ''),
    highlighted: place.highlighted === true
  }
}
