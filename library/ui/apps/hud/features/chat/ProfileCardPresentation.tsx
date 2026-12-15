// Profile card: the menu on another player, opened by a click on a sender's name or picture, an
// @mention, a nearby avatar in the world or a friend row's menu button. The shared ContextMenu draws it
// on its `user` surface: the player's picture, name and wallet (each copies itself) and the friendship
// button, then Mention, View Profile, Chat, Call, Hush or Hear, Gift, Jump to Location and Invite to
// Community, then Report and Block. (A community card's member menu is its own: MemberMenu.)

import { useLayoutEffect, useRef, useState } from 'react'
import { Avatar, ContextMenu, type ContextMenuItem } from '../../design'
import { inviteSubmenuItem } from '../communities/InviteToCommunity'
import jumpInIcon from '../../assets/friends/jump-in.png'
import { splitName, userColor } from '@explorer-core/lib/identity'
import { looksClaimed, mentionName } from '@explorer-core/engine/mention'
import { peekProfile } from '../session/profileStore'
import type { Relationship } from '@explorer-core/lib/relationship'
import { USER_MENU_ICON, friendshipButton } from '../profileCard/userMenu'
import styles from './ProfileCard.module.css'
import { MenusBlock, MenusCall, MenusChatDm, MenusGift, MenusHush, MenusMention, MenusPassport, MenusReport, MenusUnhush } from '@dcl/one-ui'

export type { Relationship } from '@explorer-core/lib/relationship'

export interface ChatUser {
  address: string
  name: string
  picture?: string
  claimed?: boolean
  nameColor?: { r: number; g: number; b: number }
}

export type MenuContext = 'default' | 'friend' | 'request' | 'blocked'

export function ProfileCardPresentation({
  user,
  x,
  y,
  above = false,
  me,
  relationship = 'none',
  context = 'default',
  inviteItems = [],
  onAddFriend,
  onUnfriend,
  onCancelRequest,
  onAcceptRequest,
  onBlock,
  onReport,
  onMention,
  onMessage,
  onCall,
  onGift,
  hushed = false,
  onSetHushed,
  onJump,
  onViewProfile,
  onClose
}: {
  user: ChatUser
  x: number
  y: number
  /** Grow upward from (x, y) — anchored to a row's menu button — instead of down from a click. */
  above?: boolean
  me?: { address?: string } | null
  /** Relationship of the local user to this profile — drives the friendship button. */
  relationship?: Relationship
  /** Which list opened it: the item set follows the reference menu for that list. */
  context?: MenuContext
  /** The Invite to Community submenu's communities; the option shows only when there are some. */
  inviteItems?: ContextMenuItem[]
  onAddFriend?: (user: ChatUser) => void
  onUnfriend?: (user: ChatUser) => void
  onCancelRequest?: (user: ChatUser) => void
  onAcceptRequest?: (user: ChatUser) => void
  onBlock?: (user: ChatUser) => void
  onReport?: (user: ChatUser) => void
  onMention?: (name: string) => void
  /** Open a DM with the user. */
  onMessage?: (user: ChatUser) => void
  /** Ring the user (a private voice call). */
  onCall?: (user: ChatUser) => void
  /** Open the gift picker for the user; absent where this session can't gift. */
  onGift?: (user: ChatUser) => void
  /** The user's nearby voice is muted for the local user: the row reads Hear instead of Hush. */
  hushed?: boolean
  /** Mute (true) or unmute the user's nearby voice. */
  onSetHushed?: (user: ChatUser, hushed: boolean) => void
  /** Travel to where this friend is (Jump to Location); set only for a friend who is not offline. */
  onJump?: (user: ChatUser) => void
  onViewProfile?: (user: ChatUser) => void
  onClose: () => void
}): React.JSX.Element {
  const cardRef = useRef<HTMLDivElement>(null)
  const isMe = !!me?.address && !!user.address && me.address.toLowerCase() === user.address.toLowerCase()
  const { base, tag } = splitName(user.name)
  const claimed = user.claimed ?? looksClaimed(user.name)
  const color = userColor(user.address, user.name, user.claimed, user.nameColor)

  const run = (fn?: (u: ChatUser) => void) => (): void => {
    onClose()
    fn?.(user)
  }

  const other = !isMe && !!user.address
  const canBlock = other && relationship !== 'blocked' && !!onBlock
  const canReport = other && !!onReport
  const showMention = context !== 'request' && context !== 'blocked' && !!onMention
  const showMessage = other && relationship !== 'blocked' && context !== 'blocked' && !!onMessage
  const showCall = other && relationship !== 'blocked' && context !== 'blocked' && !!onCall
  const showGift = other && context !== 'request' && context !== 'blocked' && !!onGift
  // offered for a blocked user too
  const showHush = other && (context === 'default' || context === 'friend') && !!onSetHushed
  const showJump = other && (context === 'default' || context === 'friend') && !!onJump

  const friendship =
    other && context !== 'blocked'
      ? friendshipButton(relationship, {
          onAdd: onAddFriend && run(onAddFriend),
          onAccept: onAcceptRequest && run(onAcceptRequest),
          onCancel: onCancelRequest && run(onCancelRequest),
          onRemove: onUnfriend && run(onUnfriend)
        })
      : undefined

  const icon = { size: USER_MENU_ICON }
  const viewProfile: ContextMenuItem[] = onViewProfile ? [{ label: 'View Profile', icon: <MenusPassport {...icon} />, onClick: run(onViewProfile) }] : []
  const block: ContextMenuItem[] = canBlock ? [{ label: 'Block', icon: <MenusBlock {...icon} />, danger: true, onClick: run(onBlock) }] : []
  const report: ContextMenuItem[] = canReport ? [{ label: 'Report', icon: <MenusReport {...icon} />, danger: true, onClick: run(onReport) }] : []
  // picking a community invites and closes the card, as any other row does
  const invite = other ? inviteSubmenuItem(inviteItems, onClose) : null

  const rows: ContextMenuItem[] = []
  // Each list's menu offers its own rows: a friend request's only the profile and the destructive pair, a
  // blocked user's only the profile. The user's own card has none.
  if (!isMe && context === 'request') {
    rows.push(...viewProfile)
    if (block.length > 0 || report.length > 0) rows.push({ kind: 'separator' }, ...block, ...report)
  } else if (!isMe && context === 'blocked') {
    rows.push(...viewProfile)
  } else if (!isMe) {
    if (showMention) {
      rows.push({
        label: 'Mention',
        icon: <MenusMention {...icon} />,
        onClick: () => {
          onMention?.(mentionName(user.name, user.address, peekProfile(user.address)?.hasClaimedName))
          onClose()
        }
      })
    }
    rows.push(...viewProfile)
    if (showMessage) rows.push({ label: 'Chat', icon: <MenusChatDm {...icon} />, onClick: run(onMessage) })
    if (showCall) rows.push({ label: 'Call', icon: <MenusCall {...icon} />, onClick: run(onCall) })
    if (showHush) {
      rows.push({
        label: hushed ? 'Hear' : 'Hush',
        icon: hushed ? <MenusUnhush {...icon} /> : <MenusHush {...icon} />,
        onClick: () => {
          onClose()
          onSetHushed?.(user, !hushed)
        }
      })
    }
    if (showGift) rows.push({ label: 'Gift', icon: <MenusGift {...icon} />, onClick: run(onGift) })
    if (showJump) rows.push({ label: 'Jump to Location', icon: <img src={jumpInIcon} alt="" width={USER_MENU_ICON} height={USER_MENU_ICON} />, onClick: run(onJump) })
    if (invite != null) rows.push(invite)
    if (report.length > 0 || block.length > 0) rows.push({ kind: 'separator' }, ...report, ...block)
  }

  const items: ContextMenuItem[] = [
    {
      kind: 'header',
      type: 'profile',
      name: base,
      tag: claimed || tag === '' ? undefined : tag,
      verified: claimed,
      nameColor: color,
      address: user.address,
      copyName: user.name,
      addressLook: 'line',
      avatar: <Avatar src={user.picture} name={base} color={color} size={60} framed />,
      action: friendship
    }
  ]
  if (rows.length > 0) items.push({ kind: 'separator' }, ...rows)

  // Start at the anchor; once laid out, keep the card on screen using its real (scaled) size. Rows and the
  // friendship button arrive after it opens and make it taller, so it is placed again when they do.
  const [pos, setPos] = useState({ left: x, top: y })
  const height = items.length + (friendship != null ? 1 : 0)
  useLayoutEffect(() => {
    const el = cardRef.current
    if (!el) return
    const r = el.getBoundingClientRect()
    const top = above ? y - r.height : y
    setPos({
      left: Math.max(8, Math.min(x, window.innerWidth - r.width - 8)),
      top: Math.max(8, Math.min(top, window.innerHeight - r.height - 8))
    })
  }, [x, y, above, height])

  // The backdrop (and click-outside-to-close) is owned by the popup layer (openPopup default
  // options); this just renders the positioned card. The stopPropagation keeps a click on the card
  // from reaching the backdrop.
  return (
    <div ref={cardRef} className={styles.card} style={{ left: pos.left, top: pos.top }} onClick={(e) => e.stopPropagation()} role="dialog" aria-label="Profile">
      <ContextMenu surface="user" items={items} aria-label={`Options for ${base}`} />
    </div>
  )
}
