// The mock HUD's gifting (?mock=1): no wallet and no transfer. Opening a gift logs it and reports it started, then
// sent a moment later, so the picker, its pending rule and the entry points can be checked without an engine or a shell.
import type { GiftTransferState, HostGifting, PendingGift } from '@explorer-core/hostContract'

const sent = new Set<(gift: PendingGift) => void>()
const transfers = new Set<(urn: string, state: GiftTransferState) => void>()
const pending: PendingGift[] = []

export const mockGifting: HostGifting = {
  available: async () => true,
  pending: async () => [...pending],
  async open(gift) {
    console.info('[mock gifting] sending', gift)
    for (const fn of transfers) fn(gift.urn, 'started')
    setTimeout(() => {
      const done = { urn: gift.urn, transferredAt: gift.transferredAt }
      pending.push(done)
      for (const fn of sent) fn(done)
      for (const fn of transfers) fn(gift.urn, 'sent')
    }, 500)
  },
  onSent(fn) {
    sent.add(fn)
    return () => sent.delete(fn)
  },
  onTransfer(fn) {
    transfers.add(fn)
    return () => transfers.delete(fn)
  }
}
