// Gift analytics and the sent sound. The host's page signs a gift and reports how its transfer went by the token
// alone; the picker knows what the gift is (the item, who it is for, wearable or emote) and says so here as it
// hands the token over. Each report then goes out as one event with that description. One gift is open at a time,
// so only the last one described is kept.
import { useEffect, useRef } from 'react'
import { gifting } from '@hud-host'
import type { GiftTransferState } from '@explorer-core/hostContract'
import type { UiSound } from '@explorer-core/engine/protocol'
import { track } from '@explorer-core/lib/analytics'

/** The gift a token's transfer is reported for. */
export interface GiftDescription {
  /** The item's urn, without the token id. */
  item: string
  receiver: string
  kind: 'wearable' | 'emote'
}

const EVENT: Record<GiftTransferState, string> = {
  started: 'sent_gift',
  sent: 'successful_gift',
  failed: 'failed_gift',
  cancelled: 'canceled_gift'
}

/** The sound of the "Gift Sent" and gift-received popups. */
export const GIFT_SOUND: UiSound = 'giftPopup'

let described: (GiftDescription & { token: string }) | null = null

/** Says what the gift of `token` is, as the picker hands it to the host. */
export function describeGift(token: string, gift: GiftDescription): void {
  described = { token, ...gift }
}

/**
 * Reports each gift's transfer as the host tells of it: an event as it starts and as it ends, and the sent sound
 * once it is sent. A transfer of a token nothing described (the page was loaded again meanwhile) has no event.
 */
export function useGiftTransfers(sender: string | undefined, playSound: (sound: UiSound) => void): void {
  const from = useRef(sender)
  from.current = sender
  useEffect(
    () =>
      gifting?.onTransfer((token, state) => {
        if (state === 'sent') playSound(GIFT_SOUND)
        if (described?.token !== token) return
        track(EVENT[state], { item: described.item, sender: from.current ?? '', receiver: described.receiver, item_type: described.kind })
        if (state === 'sent') described = null
      }),
    [playSound]
  )
}
