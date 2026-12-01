import type { DiscoverPlace } from './placesApi'

const MAX_PLACE_NAME_CODE_POINTS = 100

export function placeAnalyticsName(title?: string | null): string {
  // A code point takes up to two UTF-16 code units. Only scan the prefix we might keep.
  return Array.from((title ?? '').slice(0, MAX_PLACE_NAME_CODE_POINTS * 2)).slice(0, MAX_PLACE_NAME_CODE_POINTS).join('')
}

export function placeAnalytics(place: DiscoverPlace): Record<string, unknown> {
  return {
    place_id: place.id,
    place_name: placeAnalyticsName(place.title),
    place_coords: place.world_name?.trim() ? place.world_name : (place.base_position ?? place.positions[0] ?? ''),
    highlighted: place.highlighted === true
  }
}
