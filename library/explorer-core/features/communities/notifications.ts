// The community notifications about invites and join requests: clicking one opens its community's
// card, and one arriving while the Communities page is open reads its Invites & Requests again.
export const COMMUNITY_REQUEST_NOTIFICATIONS: ReadonlySet<string> = new Set([
  'community_invite_received',
  'community_request_to_join_received',
  'community_request_to_join_accepted'
])

// The community notifications whose click opens their community's card: those, a new announcement,
// the ownership handed to the user, and a new event of the community (which names its community
// only for the members it was sent to).
export const COMMUNITY_CARD_NOTIFICATIONS: ReadonlySet<string> = new Set([
  ...COMMUNITY_REQUEST_NOTIFICATIONS,
  'community_post_added',
  'community_ownership_transferred',
  'event_created'
])

// The user's place in a community changed (a request of theirs accepted, the ownership handed to
// them): its open card reads the community again.
export const COMMUNITY_REREAD_NOTIFICATIONS: ReadonlySet<string> = new Set(['community_request_to_join_accepted', 'community_ownership_transferred'])

// A community deleted, by its owner or for a content violation: its open card closes.
export const COMMUNITY_DELETED_NOTIFICATIONS: ReadonlySet<string> = new Set(['community_deleted', 'community_deleted_content_violation'])
