// The gift-received popup: a `transfer_received` notification from the poll opens it on its own, next to the usual
// new-notification toast, and its row in the panel opens it again. Gifts that arrive together open one after another,
// in turn with the rewards (../notifications/arrivalPopups), up to GIFT_POPUPS_MAX on screen or waiting; a gift on
// screen or waiting is not opened twice. It shows who sent the gift and the item (read from the notification's
// `tokenUri`) on its rarity tile, with rays behind. GO TO BACKPACK opens the Backpack on the item's tab, Emotes for an
// emote; CLOSE, or a click outside, only closes it.

import { useEffect, useState } from 'react'
import type { AppNotification } from '@explorer-core/engine/protocol'
import { loadGiftItem, type GiftableKind, type GiftItem } from '@explorer-core/features/gifting/giftItem'
import { knownUserColor, useProfile } from '../session/profileStore'
import { useOptionalSession } from '../session/SessionContext'
import { nativeProfileImage } from '@hud-host'
import { openBackpack } from '../backpack/backpackOpener'
import { ItemTile, RaysPopup } from '../rewards/RewardPopup'
import { clearArrivalPopups, countArrivalPopups, queueArrivalPopup } from '../notifications/arrivalPopups'
import { GIFT_SOUND } from './giftTracking'
import styles from './GiftReceivedPopup.module.css'
import { Button } from '@dcl/one-ui'

const GIFT_TYPE = 'transfer_received'
export const GIFT_ON_ITS_WAY = "It's on its way to your Backpack."

const UNKNOWN_ITEM_NAME = 'Unknown Item'
/** How many gift popups the poll keeps on screen or waiting. A transfer of many items (an airdrop, a move between
 *  the player's own wallets) is one notification for each item: the rest show as toasts and in the panel only. */
export const GIFT_POPUPS_MAX = 3

export interface GiftNotice {
  /** The notification's id, by which a gift on screen or waiting is told from a new one. */
  id?: string
  senderAddress: string
  tokenUri?: string
}

/** The gift a notification announces; null for any other type, or one without a sender. */
export function giftOf(n: AppNotification): GiftNotice | null {
  if (n.type !== GIFT_TYPE) return null
  const m = n.metadata ?? {}
  const sender = typeof m.senderAddress === 'string' ? m.senderAddress : ''
  if (!/^0x[0-9a-fA-F]{40}$/.test(sender)) return null
  return { id: n.id, senderAddress: sender, ...(typeof m.tokenUri === 'string' && m.tokenUri ? { tokenUri: m.tokenUri } : {}) }
}

/** Opens the popup for a gift notification, after the popups already on screen or waiting; a gift among those is
 *  not opened again. */
export function openGiftReceived(gift: GiftNotice): void {
  queueArrivalPopup({
    kind: 'gift',
    key: gift.id,
    render: (close) => (
      <GiftReceivedPopup
        gift={gift}
        onClose={close}
        onOpenBackpack={(kind) => {
          close()
          openBackpack(kind === 'emote' ? 'emotes' : 'wearables')
        }}
      />
    ),
    backdropClickCloses: true
  })
}

/** Open a popup for each gift in the list, in the order given (oldest first), while fewer than GIFT_POPUPS_MAX are
 *  on screen or waiting. */
export function queueGiftPopups(list: AppNotification[]): void {
  for (const n of list) {
    if (countArrivalPopups('gift') >= GIFT_POPUPS_MAX) return
    const gift = giftOf(n)
    if (gift != null) openGiftReceived(gift)
  }
}

/** Close the gift on screen and drop the ones waiting (logout). */
export function clearGiftPopups(): void {
  clearArrivalPopups('gift')
}

type Load = { state: 'loading' } | { state: 'done'; item: GiftItem | null }

export function GiftReceivedPopup({
  gift,
  onClose,
  onOpenBackpack,
  load = loadGiftItem
}: {
  gift: GiftNotice
  onClose: () => void
  onOpenBackpack: (kind: GiftableKind) => void
  load?: (tokenUri: string | undefined) => Promise<GiftItem | null>
}): React.JSX.Element {
  const [item, setItem] = useState<Load>({ state: 'loading' })
  const sender = useProfile(gift.senderAddress)
  const playSound = useOptionalSession()?.playSound
  useEffect(() => playSound?.(GIFT_SOUND), [playSound])

  useEffect(() => {
    let live = true
    load(gift.tokenUri)
      .catch(() => null)
      .then((found) => {
        if (live) setItem({ state: 'done', item: found })
      })
    return () => {
      live = false
    }
  }, [gift.tokenUri, load])

  const loaded = item.state === 'done' ? item.item : null
  const name = item.state === 'loading' ? 'Loading...' : loaded?.name || UNKNOWN_ITEM_NAME
  const kind: GiftableKind = loaded?.kind ?? 'wearable'
  const rarity = loaded?.rarity ?? 'base'

  return (
    <RaysPopup rarity={rarity} labelledBy="gift-received-title">
      <span className={styles.subtitle}>ON ITS WAY TO YOUR BACKPACK</span>
      <h2 id="gift-received-title" className={styles.title}>
        FROM{' '}
        {sender != null ? (
          <span style={{ color: knownUserColor(gift.senderAddress, sender.name) }}>{sender.name}</span>
        ) : (
          <span>{`${gift.senderAddress.slice(0, 6)}…${gift.senderAddress.slice(-4)}`}</span>
        )}
      </h2>
      <ItemTile rarity={rarity} image={loaded?.imageUrl ? nativeProfileImage(loaded.imageUrl) : undefined} category={loaded?.category} />
      <p className={styles.name} aria-busy={item.state === 'loading'}>
        {name}
      </p>
      <div className={styles.actions}>
        <Button appearance="hud" variant="secondary" size="lg" onClick={onClose}>
          CLOSE
        </Button>
        <Button appearance="hud" size="lg" onClick={() => onOpenBackpack(kind)}>
          GO TO BACKPACK
        </Button>
      </div>
    </RaysPopup>
  )
}
