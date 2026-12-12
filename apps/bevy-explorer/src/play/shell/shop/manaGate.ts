// The one rule for whether a buyer is shown paying in MANA in the in-world Shop: the MANA equivalent under a price, the
// MANA row when choosing how to pay, a cart paid in MANA. Every MANA feature asks this: the shell's purchase directly, the
// HUD through capabilities' `mana` (a web3 wallet) and `manaWhenHeld` (a managed account, shown MANA while its header
// MANA is above zero).

import type { ShopWalletKind } from '@dcl/one-ui/apps/shop/shopProtocol'

/**
 * Whether a buyer whose wallet here is `wallet` sees MANA, with the `shop-mana-in-world` switch read as `flag`: the switch
 * on, and a self-custody (web3) wallet, or a managed (web2) account that holds MANA (`holdsMana`: its MANA on the chain
 * the Shop settles on, above zero), whose in-app signer signs the relayed payment. The same rule as the web Shop's
 * (`offersMana`, library/shop/model/settlement.ts).
 */
export function seesMana({ flag, wallet, holdsMana = false }: { flag: boolean; wallet: ShopWalletKind | null; holdsMana?: boolean }): boolean {
  return flag && (wallet === 'web3' || (wallet === 'managed' && holdsMana))
}

/**
 * Whether a buyer's MANA is worth reading to decide `seesMana`: the switch on, and a web3 wallet, or a managed account
 * while the relay is on (`relayed`): its signer holds no gas, so it pays MANA only through the relay, as on the web Shop.
 */
export function mayHoldMana({ flag, wallet, relayed }: { flag: boolean; wallet: ShopWalletKind | null; relayed: boolean }): boolean {
  return flag && (wallet === 'web3' || (wallet === 'managed' && relayed))
}

/**
 * Paying one item with Credits and MANA together (the balance pays part, MANA the rest): only to a web3 wallet shown MANA,
 * and only while `dapps-shop-credits-mana-split` is on (`split`), the same switch the web Shop and the credits node read:
 * the node refuses a Credits part while it is off, whatever a page shows. A managed account holding MANA pays MANA alone,
 * as on the web Shop (library/shop/payment/present.ts).
 */
export function seesSplit({ flag, split, wallet }: { flag: boolean; split: boolean; wallet: ShopWalletKind | null }): boolean {
  return split && wallet === 'web3' && seesMana({ flag, wallet })
}

/**
 * Paying a cart with Credits and MANA together: to a buyer shown the one-item split (`seesSplit`), and only while
 * `dapps-shop-credits-mana-cart-split` is on (`cart`). The HUD must also take the cart's parts by their receipts; that is
 * the request's to say, not the buyer's.
 */
export function seesCartSplit({ flag, split, cart, wallet }: { flag: boolean; split: boolean; cart: boolean; wallet: ShopWalletKind | null }): boolean {
  return cart && seesSplit({ flag, split, wallet })
}
