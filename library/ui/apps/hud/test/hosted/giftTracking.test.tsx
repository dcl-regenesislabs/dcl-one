// A gift's analytics and its sent sound (features/gifting/giftTracking): the picker says what the gift is as it hands
// the token to the host, and each word from the host on that token's transfer is one event.
import { describe, it, expect, afterEach, beforeEach, vi } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import type { GiftableItem, GiftingPageMessage, UiSound } from '@explorer-core/engine/protocol'
import type { GiftTransferState, HostGifting } from '@explorer-core/hostContract'
import { pending } from '@explorer-core/lib/analytics'
import { PopupHost, ToastHost, resetPopups } from '../../design'
import { GiftPicker } from '../../features/gifting/GiftPicker'
import { useGiftTransfers } from '../../features/gifting/giftTracking'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeSession } from '../harness'

const ME = '0x' + '1'.repeat(40)
const RECIPIENT = { address: '0x' + '2'.repeat(40), name: 'Bob' }
const HAT = 'urn:decentraland:matic:collections-v2:0xabc:0'
const DANCE = 'urn:decentraland:matic:collections-v2:0xdef:3'

const item = (urn: string, name: string): GiftableItem => ({ urn, name, rarity: 'epic', category: 'hat', amount: 1, tokens: [{ urn: `${urn}:7`, tokenId: '7', transferredAt: 100 }] })
const page = (catalog: 'wearables' | 'emotes', items: GiftableItem[]): GiftingPageMessage => ({ kind: 'giftingPage', catalog, items, total: items.length, equipped: [], failed: false, requestId: 1 })

let tell: (urn: string, state: GiftTransferState) => void
let host: HostGifting
vi.mock('@hud-host', async (importOriginal) => ({
  ...(await importOriginal<object>()),
  get gifting() {
    return host
  }
}))

beforeEach(() => {
  tell = () => undefined
  host = {
    available: async () => true,
    pending: async () => [],
    open: async () => undefined,
    onSent: () => () => undefined,
    onTransfer: (fn) => {
      tell = fn
      return () => {
        tell = () => undefined
      }
    }
  }
})
afterEach(() => {
  act(() => resetPopups())
})

function Tracker({ playSound }: { playSound: (sound: UiSound) => void }): null {
  useGiftTransfers(ME, playSound)
  return null
}

/** The app with the picker open on `catalog`'s items; returns the sounds played. */
function open(catalog: 'wearables' | 'emotes', items: GiftableItem[]): ReturnType<typeof vi.fn> {
  const session = fakeSession()
  session.queryGifting = vi.fn(async (q: { catalog: string }) => page(catalog, q.catalog === catalog ? items : []))
  const playSound = vi.fn()
  render(
    <SessionProvider value={session}>
      <Tracker playSound={playSound} />
      <GiftPicker recipient={RECIPIENT} onClose={() => undefined} />
      <PopupHost />
      <ToastHost />
    </SessionProvider>
  )
  return playSound
}

const gifts = (from: number): unknown[] =>
  pending()
    .slice(from)
    .filter((e) => /_gift$/.test(e.event))
    .map((e) => [e.event, e.properties.item, e.properties.sender, e.properties.receiver, e.properties.item_type])

describe('a gift’s analytics', () => {
  it('reports the transfer starting, failing, starting again and being sent, with the item, both accounts and its kind', async () => {
    const playSound = open('wearables', [item(HAT, 'Cool Hat')])
    const from = pending().length
    fireEvent.click(await screen.findByRole('button', { name: 'Cool Hat' }))
    fireEvent.click(screen.getByRole('button', { name: 'SEND GIFT' }))
    // handed to the host, which has not confirmed it yet: nothing is reported
    expect(gifts(from)).toEqual([])
    const row = (event: string): unknown[] => [event, HAT, ME, RECIPIENT.address, 'wearable']
    act(() => tell(`${HAT}:7`, 'started'))
    act(() => tell(`${HAT}:7`, 'failed'))
    expect(playSound).not.toHaveBeenCalled()
    act(() => tell(`${HAT}:7`, 'started'))
    act(() => tell(`${HAT}:7`, 'sent'))
    expect(gifts(from)).toEqual([row('sent_gift'), row('failed_gift'), row('sent_gift'), row('successful_gift')])
    expect(playSound.mock.calls).toEqual([['giftPopup']])
  })

  it('reports a gift closed before the wallet signed as cancelled, and an emote as an emote', async () => {
    open('emotes', [item(DANCE, 'Dance Move')])
    const from = pending().length
    fireEvent.click(screen.getByRole('tab', { name: 'EMOTES' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Dance Move' }))
    fireEvent.click(screen.getByRole('button', { name: 'SEND GIFT' }))
    act(() => tell(`${DANCE}:7`, 'started'))
    act(() => tell(`${DANCE}:7`, 'cancelled'))
    expect(gifts(from)).toEqual([
      ['sent_gift', DANCE, ME, RECIPIENT.address, 'emote'],
      ['canceled_gift', DANCE, ME, RECIPIENT.address, 'emote']
    ])
  })

  it('reports nothing for a token the picker did not hand over, and still plays the sent sound', async () => {
    const playSound = open('wearables', [item(HAT, 'Cool Hat')])
    const from = pending().length
    await screen.findByRole('button', { name: 'Cool Hat' })
    act(() => tell(`${HAT}:99`, 'started'))
    act(() => tell(`${HAT}:99`, 'sent'))
    expect(gifts(from)).toEqual([])
    expect(playSound.mock.calls).toEqual([['giftPopup']])
  })
})
