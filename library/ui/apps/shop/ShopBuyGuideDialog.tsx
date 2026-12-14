// What a buyer needs to pay an item it can't pay from this session: MANA on the item's network, that network's coin for
// the fee, and a web3 wallet holding both. On the web modal with its title bar, in the Buy MANA dialog's look
// (ShopBuyManaDialog): a lead, a box of what is needed, where to get it, and one way on.
import type { RefObject } from 'react'
import { Button } from '../../components/Button/Button'
import { Modal } from '../../components/Modal/Modal'
import { GeneralEthereum, GeneralWallet } from '../../foundations/icons/general'
import { ShopManaMark } from './ShopManaMark'
import styles from './ShopBuyManaDialog.module.css'

export type ShopBuyGuideNetwork = 'ethereum' | 'polygon'

export type ShopBuyGuideDialogProps = {
  network: ShopBuyGuideNetwork
  /** The item's price in MANA, as shown ("2"), or null when it isn't known yet. */
  price: string | null
  onClose(): void
  /** Sign out of this (email) session and sign in with a web3 wallet, back on this item. */
  onUseWallet?: () => void
  /** Where to learn to set up a wallet. */
  setupUrl?: string
  returnFocusRef?: RefObject<HTMLElement | null>
}

const NETWORK = { ethereum: 'Ethereum', polygon: 'Polygon' } as const
const COIN = { ethereum: 'ETH', polygon: 'POL' } as const

/** What it takes to buy an item from a web3 wallet, and where to get it. */
export function ShopBuyGuideDialog({ network, price, onClose, onUseWallet, setupUrl, returnFocusRef }: ShopBuyGuideDialogProps) {
  const chain = NETWORK[network]
  return (
    <Modal layout="titled" title="What you need to buy this" onClose={onClose} returnFocusRef={returnFocusRef}>
      <div className={styles.column} data-testid="buy-guide">
        <p className={styles.lead}>This item is sold on {chain}. It is bought from a web3 wallet that holds:</p>
        <ul className={styles.box}>
          <li className={styles.benefit}>
            <ShopManaMark network={network} size={20} />
            {price ? `${price} MANA on ${chain}, the item's price` : `MANA on ${chain}, for the item's price`}
          </li>
          <li className={styles.benefit}>
            <GeneralEthereum size={20} aria-hidden="true" focusable="false" />
            Some {COIN[network]} on {chain}, to pay the network fee (gas)
          </li>
          <li className={styles.benefit}>
            <GeneralWallet size={20} aria-hidden="true" focusable="false" />
            A web3 wallet such as MetaMask: an email account can&apos;t pay on {chain}
          </li>
        </ul>
        <p className={styles.text}>
          You can buy {chain} MANA by card with Transak: sign in with your wallet, then open Account › Wallets and choose
          Buy MANA on {chain}. Once your wallet holds both, come back here to buy this item.
        </p>
        <div className={styles.action}>
          {onUseWallet ? (
            <>
              <Button size="lg" className={styles.wide} onClick={onUseWallet} data-testid="buy-guide-wallet">
                Switch to a web3 wallet
              </Button>
              <p className={styles.footnote}>You&apos;ll sign out of your email account and come back to this item.</p>
            </>
          ) : null}
          {setupUrl ? (
            <p className={styles.footnote}>
              Don&apos;t have a wallet yet?{' '}
              <a href={setupUrl} target="_blank" rel="noreferrer">
                Learn how to set one up
              </a>
            </p>
          ) : null}
        </div>
      </div>
    </Modal>
  )
}
