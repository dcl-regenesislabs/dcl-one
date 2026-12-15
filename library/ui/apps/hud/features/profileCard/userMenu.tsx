// What the menus on another player share (the profile card, the passport's options, a community member's
// menu), each drawn by the shared ContextMenu on its `user` surface: the rows' icon size and the head's
// friendship button.

import { FriendCTA, type FriendCTALabels } from '@dcl/one-ui'
import type { Relationship } from '@explorer-core/lib/relationship'

/** The icon size of a row on the `user` surface. */
export const USER_MENU_ICON = 22

const LABELS: Partial<FriendCTALabels> = {
  add: 'Add Friend',
  sent: 'Request Sent',
  cancel: 'Cancel Request',
  friend: 'Friend',
  unfriend: 'Remove Friend'
}

/** The friendship steps a menu's head offers; a step left out draws no button for its relationship. */
export interface FriendshipSteps {
  onAdd?: () => void
  onAccept?: () => void
  onCancel?: () => void
  onRemove?: () => void
}

/** The head's friendship button for a relationship: what it is, and on hover or focus what a press does.
 *  Undefined where the relationship has no step here (a blocked user, or one the caller left out). */
export function friendshipButton(relationship: Relationship, steps: FriendshipSteps): React.JSX.Element | undefined {
  if (relationship === 'friend' && steps.onRemove != null) return <FriendCTA status="friend" labels={LABELS} onClick={steps.onRemove} />
  if (relationship === 'requested' && steps.onCancel != null) return <FriendCTA status="sent" labels={LABELS} onClick={steps.onCancel} />
  if (relationship === 'incoming' && steps.onAccept != null) return <FriendCTA status="add" labels={{ add: 'Accept Friend' }} onClick={steps.onAccept} />
  if (relationship === 'none' && steps.onAdd != null) return <FriendCTA status="add" labels={LABELS} onClick={steps.onAdd} />
  return undefined
}
