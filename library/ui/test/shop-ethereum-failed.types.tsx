import type { ShopEthereumSendState } from '../apps/shop/ShopEthereumSend'

// Only a purchase stopped before it was sent says why: one turned down on Ethereum or dropped has no such cause.
export const soldBeforeSending: ShopEthereumSendState = {
  kind: 'failed',
  reason: 'rejected',
  cause: 'sold',
  steps: []
}
export const stoppedWithoutACause: ShopEthereumSendState = {
  kind: 'failed',
  reason: 'rejected',
  steps: []
}
export const revertedWithCause: ShopEthereumSendState = {
  kind: 'failed',
  reason: 'reverted',
  // @ts-expect-error A turned-down step reached Ethereum: the check before sending found nothing.
  cause: 'sold',
  steps: []
}
export const droppedWithCause: ShopEthereumSendState = {
  kind: 'failed',
  reason: 'dropped',
  // @ts-expect-error A dropped transaction was sent: the check before sending found nothing.
  cause: 'listing-ended',
  steps: []
}
export const unknownCause: ShopEthereumSendState = {
  kind: 'failed',
  reason: 'rejected',
  // @ts-expect-error Not a cause the check before sending can give.
  cause: 'expired',
  steps: []
}
