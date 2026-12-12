// The categories a place can be listed under, in the order product agreed: the Places chips follow it, and a
// place's detail lists its categories in it, whatever order the API returns them in.
export const PLACE_CATEGORIES: readonly { id: string; name: string }[] = [
  { id: 'social', name: 'Social' },
  { id: 'game', name: 'Game' },
  { id: 'music', name: 'Music' },
  { id: 'art', name: 'Art' },
  { id: 'fashion', name: 'Fashion' },
  { id: 'sports', name: 'Sports' },
  { id: 'education', name: 'Education' },
  { id: 'business', name: 'Business' },
  { id: 'shop', name: 'Shop' }
]

// The chip after All. It is no category of the places API: it selects the curated set (the destinations
// feed's `only_highlighted`), which comes in the feed's own order, so no category and no sort apply to it.
export const FEATURED_CATEGORY = 'featured'
