import type { ShopEthereumSendState } from '../apps/shop/ShopEthereumSend'

const item = { name: 'Pixel Cap', kind: 'Wearable' }

// A purchase is complete when its last step, the purchase or the registration, went through, after the MANA's
// authorization when it took one.
export const bought: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  steps: [{ step: 'buy', state: 'confirmed' }]
}
export const authorizedThenBought: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  steps: [
    { step: 'approve', state: 'confirmed', fee: 1n },
    { step: 'register', state: 'confirmed', fee: 1n }
  ]
}

export const turnedDown: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  // @ts-expect-error A purchase that was turned down isn't complete.
  steps: [{ step: 'buy', state: 'failed' }]
}
export const authorizedOnly: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  // @ts-expect-error An authorization alone buys nothing.
  steps: [{ step: 'approve', state: 'confirmed' }]
}
export const stillOnItsWay: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  // @ts-expect-error A registration on its way isn't complete.
  steps: [{ step: 'register', state: 'sent' }]
}
export const nothingSent: ShopEthereumSendState = {
  kind: 'complete',
  item,
  price: 1n,
  // @ts-expect-error A purchase with no step bought nothing.
  steps: []
}
