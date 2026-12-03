import { describe, it, expect, afterEach, vi } from 'vitest'
import { act, render, screen, waitFor } from '@testing-library/react'
import type { AppNotification } from '@explorer-core/engine/protocol'
import type { GiftItem } from '@explorer-core/features/gifting/giftItem'
import { PopupHost, resetPopups } from '../../design'
import { setBackpackOpener } from '../../features/backpack/backpackOpener'
import { GIFT_POPUPS_MAX, GiftReceivedPopup, clearGiftPopups, giftOf, openGiftReceived, queueGiftPopups } from '../../features/gifting/GiftReceivedPopup'
import { giftTarget, summarize } from '../../features/notifications/summary'
import { SessionProvider } from '../../features/session/SessionContext'
import { fakeSession } from '../harness'

const SENDER = '0x1234567890abcdef1234567890abcdef12345678'
const URI = 'https://peer.example.com/lambdas/collections/standard/erc721/137/0xabc/1/2'

const gift = (metadata: Record<string, unknown> = {}): AppNotification => ({
  id: 'g1',
  type: 'transfer_received',
  timestamp: String(Date.now()),
  read: false,
  metadata: { senderAddress: SENDER, receiverAddress: '0x' + '9'.repeat(40), tokenUri: URI, ...metadata }
})

const ITEM: GiftItem = { name: 'Cool Hat', description: '', imageUrl: 'https://example.com/t.png', rarity: 'epic', category: 'hat', kind: 'wearable' }

afterEach(() => {
  act(() => {
    clearGiftPopups()
    resetPopups()
  })
  setBackpackOpener(null)
})

describe('a gift notification', () => {
  it('reads "Gift received", naming the sender by their short address until their profile is known', () => {
    expect(summarize(gift())).toMatchObject({ title: 'Gift received', body: "0x1234…5678 sent you something! It's on its way to your Backpack." })
  })

  it('shows the gift picture unity shows, whole, since it names none of its own', () => {
    const { image, fitImage } = summarize(gift())
    expect(image).toMatch(/gift-thumbnail/)
    expect(fitImage).toBe(true)
    expect(summarize({ ...gift(), type: 'tip_received' }).image).toBeUndefined()
  })

  it('carries its id, the sender and the token uri; other types and senders that are not addresses carry nothing', () => {
    expect(giftOf(gift())).toEqual({ id: 'g1', senderAddress: SENDER, tokenUri: URI })
    expect(giftOf(gift({ senderAddress: 'nope' }))).toBeNull()
    expect(giftOf({ ...gift(), type: 'tip_received' })).toBeNull()
    expect(giftTarget({ ...gift(), type: 'tip_received' })).toBeUndefined()
  })
})

describe('the gift-received popup', () => {
  it('shows the item it loads and the sender', async () => {
    render(<GiftReceivedPopup gift={{ senderAddress: SENDER, tokenUri: URI }} onClose={() => undefined} onOpenBackpack={() => undefined} load={async () => ITEM} />)
    expect(screen.getByText('Loading...')).toBeTruthy()
    expect(screen.getByRole('dialog').textContent).toContain('0x1234…5678')
    expect(await screen.findByText('Cool Hat')).toBeTruthy()
    expect(screen.getByText('ON ITS WAY TO YOUR BACKPACK')).toBeTruthy()
    expect(screen.getByRole('dialog').getAttribute('data-rarity')).toBe('epic')
  })

  it('names an item it could not load Unknown Item', async () => {
    render(<GiftReceivedPopup gift={{ senderAddress: SENDER }} onClose={() => undefined} onOpenBackpack={() => undefined} load={async () => null} />)
    expect(await screen.findByText('Unknown Item')).toBeTruthy()
  })

  it('GO TO BACKPACK opens the Backpack on Emotes for an emote, and closes the popup', async () => {
    const opener = vi.fn()
    setBackpackOpener(opener)
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ name: 'Dance Move', attributes: [{ trait_type: 'Category', value: 'dance' }] }), { status: 200 })
    )
    render(<PopupHost />)
    act(() => giftTarget(gift())?.())
    await screen.findByText('Dance Move')
    act(() => screen.getByRole('button', { name: 'GO TO BACKPACK' }).click())
    expect(opener).toHaveBeenCalledWith('emotes')
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    fetchSpy.mockRestore()
  })

  it('plays the gift sound once as it shows', async () => {
    const session = fakeSession()
    const view = render(
      <SessionProvider value={session}>
        <GiftReceivedPopup gift={{ senderAddress: SENDER }} onClose={() => undefined} onOpenBackpack={() => undefined} load={async () => ITEM} />
      </SessionProvider>
    )
    await screen.findByText('Cool Hat')
    view.rerender(
      <SessionProvider value={{ ...session }}>
        <GiftReceivedPopup gift={{ senderAddress: SENDER }} onClose={() => undefined} onOpenBackpack={() => undefined} load={async () => ITEM} />
      </SessionProvider>
    )
    expect(vi.mocked(session.playSound).mock.calls).toEqual([['giftPopup']])
  })

  it('CLOSE only closes it', async () => {
    const opener = vi.fn()
    setBackpackOpener(opener)
    render(<PopupHost />)
    act(() => openGiftReceived({ senderAddress: SENDER }))
    act(() => screen.getByRole('button', { name: 'CLOSE' }).click())
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(opener).not.toHaveBeenCalled()
  })
})

describe('gift popups', () => {
  const close = (): void => act(() => screen.getByRole('button', { name: 'CLOSE' }).click())
  const named = (id: string, name: string): AppNotification => ({ ...gift({ tokenUri: `https://peer.example.com/${name}` }), id })
  const other: AppNotification = { id: 'x', type: 'item_sold', timestamp: String(Date.now()), read: false, metadata: { title: 'Sold' } }

  it('open one at a time, in the order given, and closing one shows the next', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(async (url) => new Response(JSON.stringify({ name: String(url).split('/').pop() }), { status: 200 }))
    render(<PopupHost />)
    act(() => queueGiftPopups([named('a', 'First'), other, named('b', 'Second')]))
    expect(await screen.findByText('First')).toBeTruthy()
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(await screen.findByText('Second')).toBeTruthy()
    close()
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    fetchSpy.mockRestore()
  })

  it('a gift on screen or waiting is not opened again by its notification', () => {
    render(<PopupHost />)
    act(() => queueGiftPopups([named('a', 'First'), named('b', 'Second')]))
    act(() => giftTarget(named('a', 'First'))?.())
    act(() => giftTarget(named('b', 'Second'))?.())
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    close()
    expect(screen.queryByRole('dialog')).toBeNull()
  })

  it('a closed gift opens again from its notification', () => {
    render(<PopupHost />)
    act(() => queueGiftPopups([gift()]))
    close()
    expect(screen.queryByRole('dialog')).toBeNull()
    act(() => giftTarget(gift())?.())
    expect(screen.getByRole('dialog')).toBeTruthy()
  })

  it('no more than GIFT_POPUPS_MAX are on screen or waiting; one over it still opens from its notification', () => {
    render(<PopupHost />)
    const many = Array.from({ length: GIFT_POPUPS_MAX + 2 }, (_, i) => named(`g${i}`, `Item${i}`))
    act(() => queueGiftPopups(many))
    act(() => queueGiftPopups([named('later', 'Later')]))
    for (let i = 0; i < GIFT_POPUPS_MAX; i++) {
      expect(screen.getAllByRole('dialog')).toHaveLength(1)
      close()
    }
    expect(screen.queryByRole('dialog')).toBeNull()
    act(() => queueGiftPopups([named('next', 'Next')]))
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
    act(() => giftTarget(many[GIFT_POPUPS_MAX])?.())
    close()
    expect(screen.getAllByRole('dialog')).toHaveLength(1)
  })

  it('clear closes the popup on screen and drops the ones waiting', () => {
    render(<PopupHost />)
    act(() => queueGiftPopups([named('a', 'First'), named('b', 'Second')]))
    act(() => clearGiftPopups())
    expect(screen.queryByRole('dialog')).toBeNull()
    act(() => queueGiftPopups([named('c', 'Third')]))
    expect(screen.getByRole('dialog')).toBeTruthy()
  })
})
