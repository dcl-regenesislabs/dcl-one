// A community card member's menu, drawn by the shared ContextMenu and opened as a popup beside the row's
// menu button; a join request's card opens it too, with every friendship step and Invite to Community after Call.

import { useLayoutEffect, useRef, useState } from 'react'
import { ContextMenu, openPopup, type ContextMenuItem } from '../../design'
import { MenusBlock, MenusCall, MenusChatDm, MenusGift, MenusPassport, MenusReport } from '@dcl/one-ui'
import { relationshipOf } from '@explorer-core/lib/relationship'
import { splitName, userColor } from '@explorer-core/lib/identity'
import type { CommunityMember } from '@explorer-core/engine/protocol'
import { useSession } from '../session/SessionContext'
import { useProfile } from '../session/profileStore'
import { openPassport } from '../profile/Passport'
import { confirmBlock, confirmUnfriend, reportUser } from '../friends/friendDialogs'
import { inviteSubmenuItem, offersInvite, useInviteToCommunityItems } from './InviteToCommunity'
import { openFriendRequest } from '../friends/FriendRequestPopup'
import { openGiftPicker } from '../gifting/GiftPicker'
import { useGiftingAvailable } from '../gifting/useGifting'
import { USER_MENU_ICON, friendshipButton } from '../profileCard/userMenu'
import styles from './MemberMenu.module.css'

/** An owner's or moderator's action on the member, as a row of the menu. */
export interface CardAction {
  label: string
  icon: React.ReactNode
  onClick: () => void
  /** Why the row cannot run; it shows greyed out. */
  disabledReason?: string
}

/** Where the menu opens from the button's centre: right of it and a little above. */
const OFFSET = { x: 11, y: -18 }

export interface MemberMenuOptions {
  /** The owner's or moderators' actions on the member; a disabled one carries its reason. */
  communityActions: CardAction[]
  /** Chat and Call are offered only in the world, where the chat is. */
  inWorld: boolean
  /** Opens the conversation with the member (the card closes first). */
  onMessage: (address: string) => void
  /** Calls the member (the card closes first). */
  onCall: (address: string) => void
  /** Runs when the menu closes by any path. */
  onClose?: () => void
  /** The header offers every friendship step (Add Friend, Accept Friend, Request Sent), not only removing a
   *  friend: for a menu whose row has no friendship button of its own (a join request's card). */
  friendshipSteps?: boolean
  /** Invite to Community follows Call instead of closing the menu (a join request's card). */
  inviteAfterCall?: boolean
}

function MemberMenu({ member, x, y, options, onClose }: { member: CommunityMember; x: number; y: number; options: MemberMenuOptions; onClose: () => void }): React.JSX.Element {
  const session = useSession()
  const known = useProfile(member.address)
  const name = known?.name ?? member.name
  const claimed = known?.hasClaimedName ?? member.hasClaimedName === true
  const { base, tag } = splitName(name)
  const address = member.address
  const isMe = session.profile.data?.address?.toLowerCase() === address.toLowerCase()
  const relationship = relationshipOf(session.friends, address)
  const blocked = relationship === 'blocked' || session.friends.blockedBy.includes(address.toLowerCase())
  const inviteItems = useInviteToCommunityItems(address, offersInvite(isMe, 'community'))
  const canGift = useGiftingAvailable() && !isMe && !blocked
  const act = session.friends.act
  const user = { address, name, picture: member.picture }
  const then = (run: () => void) => (): void => {
    onClose()
    run()
  }

  // only a friendship to remove, unless asked for every step: the row's own button covers the rest
  // (no step while the friendships are unknown)
  const steps = options.friendshipSteps === true && !isMe && !blocked && session.friends.available && !session.friends.loading
  const friendship = friendshipButton(relationship, {
    onRemove: then(() => void confirmUnfriend(user).then((ok) => ok && act('delete', address))),
    ...(steps
      ? {
          onAdd: then(() => openFriendRequest('send', user)),
          onAccept: then(() => openFriendRequest('accept', user)),
          onCancel: then(() => act('cancel', address))
        }
      : {})
  })
  const items: ContextMenuItem[] = [
    {
      kind: 'header',
      type: 'profile',
      name: base,
      tag: claimed ? undefined : tag !== '' ? tag : `#${address.slice(-4)}`,
      verified: claimed,
      nameColor: userColor(address, name, claimed, known?.nameColor),
      address,
      copyName: name,
      addressLook: 'line',
      action: friendship
    },
    { kind: 'separator' },
    { label: 'View Profile', icon: <MenusPassport size={USER_MENU_ICON} />, onClick: then(() => openPassport(address)) },
    ...(options.inWorld
      ? [
          { label: 'Chat', icon: <MenusChatDm size={USER_MENU_ICON} />, onClick: then(() => options.onMessage(address)) },
          { label: 'Call', icon: <MenusCall size={USER_MENU_ICON} />, onClick: then(() => options.onCall(address)) }
        ]
      : []),
  ]
  const invite = inviteSubmenuItem(inviteItems, onClose)
  if (options.inviteAfterCall === true && invite != null) items.push(invite)
  if (canGift) items.push({ label: 'Gift', icon: <MenusGift size={USER_MENU_ICON} />, onClick: then(() => openGiftPicker({ address, name })) })
  if (options.communityActions.length > 0) {
    items.push({ kind: 'separator' })
    for (const a of options.communityActions) {
      items.push(a.disabledReason != null ? { label: a.label, icon: a.icon, disabledReason: a.disabledReason } : { label: a.label, icon: a.icon, onClick: then(a.onClick) })
    }
  }
  items.push({ kind: 'separator' })
  if (!blocked) items.push({ label: 'Block', icon: <MenusBlock size={USER_MENU_ICON} />, danger: true, onClick: then(() => void confirmBlock(base).then((ok) => ok && act('block', address))) })
  items.push({ label: 'Report', icon: <MenusReport size={USER_MENU_ICON} />, danger: true, onClick: then(() => void reportUser(session.profile.data?.address, address, session.openExternalUrl)) })
  if (options.inviteAfterCall !== true && invite != null) items.push(invite)

  // open at the anchor, then keep the menu on screen once its real (scaled) size is known
  const ref = useRef<HTMLDivElement>(null)
  const [pos, setPos] = useState({ left: x, top: y })
  const rows = items.length
  useLayoutEffect(() => {
    const el = ref.current
    if (el == null) return
    const r = el.getBoundingClientRect()
    setPos({ left: Math.max(8, Math.min(x, window.innerWidth - r.width - 8)), top: Math.max(8, Math.min(y, window.innerHeight - r.height - 8)) })
  }, [x, y, rows])

  return (
    <div ref={ref} className={styles.anchor} style={{ left: pos.left, top: pos.top }} onClick={(e) => e.stopPropagation()}>
      <ContextMenu surface="user" items={items} aria-label={`Options for ${base}`} />
    </div>
  )
}

/** Open a member's menu at their row's menu button; returns the close handle. */
export function openMemberMenu(member: CommunityMember, anchor: HTMLElement, scale: number, options: MemberMenuOptions): () => void {
  const r = anchor.getBoundingClientRect()
  const x = r.left + r.width / 2 + OFFSET.x * scale
  const y = r.top + r.height / 2 + OFFSET.y * scale
  return openPopup((close) => <MemberMenu member={member} x={x} y={y} options={options} onClose={close} />, { dim: false, onClose: options.onClose })
}
