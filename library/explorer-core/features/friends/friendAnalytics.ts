import { track } from '../../lib/analytics'

export type FriendJumpSource = 'friends_panel' | 'passport' | 'user_context_menu' | 'community_members_context_menu'

export function friendJumpClicked({
  source,
  startup,
  parcel,
  legacyReceiverId
}: {
  source: FriendJumpSource | 'lobby'
  startup: boolean
  parcel?: { x: number; y: number } | null
  legacyReceiverId?: string
}): void {
  track('jump_to_friend_clicked', {
    source,
    is_startup: startup,
    ...(parcel != null && { friend_position: `(${parcel.x}, ${parcel.y})` }),
    ...(legacyReceiverId != null && { receiver_id: legacyReceiverId })
  })
}
