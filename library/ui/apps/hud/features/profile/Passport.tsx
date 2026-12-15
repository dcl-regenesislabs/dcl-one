// Smart wrapper for the full-screen passport: resolves a user by address from the profile store, kicks off
// the rich-profile fetch, and renders the presentational ProfilePassport. Opened as a popup via
// openPassport() (from the profile card's "View Passport" and the sidebar's own profile), so it lives
// in the HUD-wide popup layer and reads the session via useSession() like the profile card.
import { offersInvite, useInviteToCommunityItems } from '../communities/InviteToCommunity'
import { useCallback, useEffect, useRef, useState } from 'react'
import { openPopup, showConfirm, topPopupOrder } from '../../design'
import { useSession } from '../session/SessionContext'
import type { ShopItemKind } from '../session/useEngineSession'
import { requestPassport, useProfile } from '../session/profileStore'
import { relationshipOf } from '@explorer-core/lib/relationship'
import { track } from '@explorer-core/lib/analytics'
import { openNameEdit } from './NameEditModal'
import { ProfilePassport, type PassportTab } from './ProfilePassport'
import { PassportAvatar, playPassportEmote } from './PassportAvatar'
import styles from './ProfilePassport.module.css'
import type { Friend, Profile } from '@explorer-core/engine/protocol'
import { splitName, userColor } from '@explorer-core/lib/identity'
import { hexToColor3 } from '@explorer-core/lib/color'
import { confirmBlock, confirmUnblock, confirmUnfriend, reportUser } from '../friends/friendDialogs'
import { openFriendRequest } from '../friends/FriendRequestPopup'
import { startCallWith } from '../voiceChat/callGate'
import { openGiftPicker } from '../gifting/GiftPicker'
import { useGiftingAvailable } from '../gifting/useGifting'
import { canJumpToFriend, jumpToFriend } from '../friends/jumpToFriend'
import { travelToPhoto } from '../gallery/reelActions'

const AVATAR_WAIT_MS = 5000

/** The dot before the passport's name. Your own passport is online: you are here. A friend's follows their status.
 *  Nobody else's presence is known, so theirs has no dot. */
export function passportPresence(friends: { list: readonly Friend[] }, address: string, isSelf: boolean): 'online' | 'away' | undefined {
  if (isSelf) return 'online'
  const a = address.toLowerCase()
  const status = friends.list.find((f) => f.address.toLowerCase() === a)?.status
  return status === 'online' || status === 'away' ? status : undefined
}

export function Passport({
  userId,
  onClose,
  onDirtyChange,
  discarded,
  initialTab
}: {
  userId: string
  /** The tab the passport opens on; Overview without it. */
  initialTab?: PassportTab
  onClose: () => void
  onDirtyChange?: (dirty: boolean) => void
  /** Set when the player closed with "Discard": the name colour is dropped with the form edits. */
  discarded?: { current: boolean }
}): React.JSX.Element {
  const session = useSession()
  const { requestOwnedNames } = session.profile
  const openShopItem = session.shop.openItem
  // The opener as the host offers it now: read again once a confirm resolves, as the host may have withdrawn it meanwhile
  // (the scene editor taking the HUD).
  const currentOpener = useRef(openShopItem)
  currentOpener.current = openShopItem
  // Unsaved edits, as the passport reports them: SHOP asks before it throws them away, as a close does.
  const dirty = useRef(false)
  const reportDirty = useCallback(
    (d: boolean) => {
      dirty.current = d
      onDirtyChange?.(d)
    },
    [onDirtyChange]
  )
  // Another surface replaces the passport (the Shop, or the Backpack after a purchase): only once the passport goes,
  // which unsaved edits make it ask first. `go` gets the surface's opener as the host offers it then.
  const leaveFor = <T,>(current: { current: T | undefined }, go: (open: T) => void): void => {
    if (!dirty.current) {
      if (current.current == null) return
      onClose()
      go(current.current)
      return
    }
    void confirmDiscardEdits().then((discard) => {
      // the opener withdrawn while the player was asked: keep the draft and the passport, as Keep editing does
      const open = current.current
      if (!discard || open == null) return
      if (discarded != null) discarded.current = true
      // nothing is left to lose, so the close it asks for goes through at once
      reportDirty(false)
      onClose()
      go(open)
    })
  }
  const shopItem = (urn: string, kind: ShopItemKind): void => leaveFor(currentOpener, (open) => open(urn, kind))
  // BUY buys over the passport, which stays (the host's purchase confirmation) until the purchase's Go to backpack;
  // where that won't open, the Shop opens on the item as VIEW does. Another purchase still open keeps its own
  // confirmation up.
  const buyShopItem = session.shop.buyItem
  const showBackpack = useRef(session.backpack.show)
  showBackpack.current = session.backpack.show
  // This passport's life, which ends as it closes: a purchase it opened is no longer followed to the Backpack, and an
  // answer that comes later opens nothing.
  const life = useRef<AbortController | null>(null)
  useEffect(() => {
    const own = new AbortController()
    life.current = own
    return () => own.abort()
  }, [])
  const buyItem = (urn: string, kind: ShopItemKind, input: 'pointer' | 'keyboard'): void => {
    if (buyShopItem == null) return shopItem(urn, kind)
    const toBackpack = (): void => leaveFor(showBackpack, (show) => show())
    const signal = life.current?.signal
    const top = topPopupOrder()
    void buyShopItem(urn, input, toBackpack, signal).then((opening) => {
      // Only while this passport is still the top popup: closed, or covered by another popup, while the shell answered
      // (up to its timeout), the Shop would take over whatever the player went to meanwhile.
      if (opening === 'unavailable' && topPopupOrder() === top) shopItem(urn, kind)
    })
  }
  // Fetch the rich profile (badges/about) on open; render identity-only until it lands.
  useEffect(() => {
    requestPassport(userId)
  }, [userId])

  const a = userId.toLowerCase()
  const isSelf = !!session.profile.data && session.profile.data.address.toLowerCase() === a
  const known = useProfile(userId)
  const canGift = useGiftingAvailable() && !isSelf
  const stored: Profile =
    known ??
    (isSelf && session.profile.data
      ? session.profile.data
      : { address: userId, name: userId, hasClaimedName: false, isGuest: false })

  // The name colour picked on your own passport: previewed here, deployed once as it closes, as
  // unity-explorer does (PassportController saves ClaimedNameColor on close). Every close path
  // (×, Escape, the scrim, Message) unmounts this component, so the save lives in the cleanup.
  const [pickedColor, setPickedColor] = useState<string | null>(null)
  const pickedRef = useRef(pickedColor)
  pickedRef.current = pickedColor
  const saveNameColorRef = useRef(session.profile.saveNameColor)
  saveNameColorRef.current = session.profile.saveNameColor
  const claimedRef = useRef(stored.hasClaimedName)
  claimedRef.current = stored.hasClaimedName
  // The colour the profile already shows, so picking it back deploys nothing.
  const shownRef = useRef(userColor(stored.address, stored.name, stored.hasClaimedName, stored.nameColor))
  shownRef.current = userColor(stored.address, stored.name, stored.hasClaimedName, stored.nameColor)
  // Still this account's own passport: a colour picked before an account switch is not the next one's.
  const ownRef = useRef(isSelf)
  ownRef.current = isSelf
  // Social butterfly counts other players' passports; one's own is `profile_opened`. Reported
  // once your profile is known, so your own passport is never taken for someone else's.
  const meKnown = session.profile.data != null
  const reported = useRef<string | null>(null)
  useEffect(() => {
    if (!meKnown || reported.current === a) return
    reported.current = a
    track(isSelf ? 'profile_opened' : 'passport_opened', { receiver_id: userId })
  }, [a, userId, isSelf, meKnown])
  useEffect(
    () => () => {
      const picked = pickedRef.current
      if (picked == null || discarded?.current === true || !claimedRef.current || !ownRef.current) return
      if (picked.toLowerCase() === shownRef.current.toLowerCase()) return
      saveNameColorRef.current(hexToColor3(picked))
    },
    [discarded]
  )
  const profile: Profile = pickedColor != null ? { ...stored, nameColor: hexToColor3(pickedColor) } : stored
  const friendUser = { address: userId, name: profile.name, picture: profile.picture }
  const inviteItems = useInviteToCommunityItems(userId, offersInvite(isSelf))
  // Waits for your own profile, so your own passport never asks.
  const { loadMutuals, loadFriendCount } = session.friends
  useEffect(() => {
    if (meKnown && !isSelf) loadMutuals(userId)
  }, [meKnown, isSelf, userId, loadMutuals])
  // Asked when the passport opens and again when the count may have changed: your friendship with
  // this player, or on your own passport the length of your friends list.
  const relationship = relationshipOf(session.friends, userId)
  const countChanges = isSelf ? session.friends.list.length : relationship
  useEffect(() => {
    if (meKnown) loadFriendCount(userId)
  }, [meKnown, userId, countChanges, loadFriendCount])

  // Only your own passport can be edited, so the claimed-name list is only worth fetching there.
  useEffect(() => {
    if (isSelf) requestOwnedNames()
  }, [isSelf, requestOwnedNames])

  // The look comes with the full profile: the column waits for it, but not for a read that never answers.
  const { look } = stored
  const read = look != null || stored.equippedWearables !== undefined || stored.badges !== undefined
  const [waited, setWaited] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setWaited(true), AVATAR_WAIT_MS)
    return () => clearTimeout(timer)
  }, [])
  const avatarName = splitName(profile.name).base

  return (
    <ProfilePassport
      profile={profile}
      isSelf={isSelf}
      avatar={look != null ? (slot) => <PassportAvatar look={look} name={avatarName} {...slot} /> : undefined}
      avatarPending={!read && !waited}
      onPlayEmote={look != null ? playPassportEmote : undefined}
      onShopItem={openShopItem != null ? shopItem : undefined}
      onBuyItem={openShopItem != null && buyShopItem != null ? buyItem : undefined}
      initialTab={initialTab}
      onDirtyChange={reportDirty}
      editing={
        isSelf && session.profile.data != null
          ? {
              saving: session.profile.saving,
              error: session.profile.saveError,
              save: session.profile.save,
              dismissError: session.profile.dismissSaveError,
              editName: () => void openNameEdit(),
              pickNameColor: setPickedColor
            }
          : undefined
      }
      relationship={relationship}
      presence={passportPresence(session.friends, userId, isSelf)}
      blockedBy={session.friends.blockedBy.includes(a)}
      onAddFriend={() => openFriendRequest('send', friendUser)}
      onMessage={(a) => {
        onClose()
        session.chat.openConversation(a)
      }}
      onCall={(a) => {
        onClose()
        startCallWith(session, a)
      }}
      onUnfriend={() => void confirmUnfriend(friendUser).then((ok) => ok && session.friends.act('delete', userId))}
      onCancelRequest={() => session.friends.act('cancel', userId)}
      onAcceptRequest={() => openFriendRequest('accept', friendUser)}
      onUnblock={() => void confirmUnblock(splitName(friendUser.name).base).then((ok) => ok && session.friends.act('unblock', userId))}
      onBlock={() => void confirmBlock(splitName(friendUser.name).base).then((ok) => ok && session.friends.act('block', userId))}
      onReport={() => void reportUser(session.profile.data?.address, userId, session.openExternalUrl)}
      onJump={
        !isSelf && canJumpToFriend(session.friends, userId)
          ? (a) => void jumpToFriend(session.map, a, 'passport').then((to) => to != null && onClose())
          : undefined
      }
      onGift={
        canGift
          ? (a) => {
              // the picker replaces the passport
              onClose()
              openGiftPicker({ address: a, name: friendUser.name })
            }
          : undefined
      }
      inviteItems={inviteItems}
      mutuals={isSelf ? undefined : session.friends.mutuals[a]}
      friendCount={session.friends.friendCounts[a]}
      onClose={onClose}
      photoActions={{
        setPublic: session.gallery.setPublic,
        remove: session.gallery.remove,
        metas: session.gallery.metas,
        loadPhoto: session.gallery.loadPhoto,
        loadWearables: session.gallery.loadWearables,
        onJumpIn: (place) => {
          // A refused Jump In leaves the passport and its photo open.
          if (travelToPhoto(place, session.map) === 'refused') return false
          onClose()
          return true
        },
        onViewPerson: (u) => openPassport(u.address)
      }}
    />
  )
}

/** Asks before unsaved profile edits are thrown away: true when the player picks Discard. */
const confirmDiscardEdits = (): Promise<boolean> =>
  showConfirm({
    title: 'Discard changes?',
    body: 'Your edits to this profile will be lost.',
    confirmLabel: 'Discard',
    cancelLabel: 'Keep editing'
  })

/** Open a user's full-screen passport as a popup, on `tab` when given. */
export function openPassport(userId: string, tab?: PassportTab): () => void {
  // Unsaved edits, kept current by the passport. A stray click on the scrim is refused outright;
  // a deliberate close — the ×, or the Escape/Cancel action, which the popup layer routes through
  // the same guard — asks first.
  const dirty = { current: false }
  // "Discard" throws away every unsaved change, the picked name colour included.
  const discarded = { current: false }
  return openPopup(
    (close) => (
      <Passport
        userId={userId}
        initialTab={tab}
        onClose={close}
        discarded={discarded}
        onDirtyChange={(d) => {
          dirty.current = d
        }}
      />
    ),
    {
      className: styles.scrim,
      backdropClickCloses: () => !dirty.current,
      // Sync `true` when there is nothing to lose, so an ordinary close stays as immediate as it
      // was; only an edit in progress opens the dialog.
      confirmClose: () =>
        !dirty.current ||
        confirmDiscardEdits().then((ok) => {
          if (ok) discarded.current = true
          return ok
        })
    }
  )
}
