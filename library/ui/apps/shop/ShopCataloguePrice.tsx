// from: shop@2d3bf62:app/src/components/Price/Price.tsx, app/src/components/CurrencyIcon/CurrencyIcon.tsx, app/src/lib/currency.ts (formatCredits)

import { ShopCredits } from '../../foundations/icons/shop'
import { GeneralWarning } from '../../foundations/icons/general'
import { formatCredits, formatCreditsFull } from '../../../shop/checkout/lib/currency'
import { formatMana, type ManaWei } from '../../../shop/model/money'
import { t } from '../../../shop/discovery/intl'
import { ShopManaMark } from './ShopManaMark'
import { CurrencyTip, useCurrencyTipsOn } from '../../components/CurrencyTip/CurrencyTip'
import creditsCoin from '../../assets/credits-coin.svg'
import styles from './ShopCataloguePrice.module.css'

/**
 * The design system's `price` sizes (Figma `price`, 4731:86210): `sm` is a 12px mark with body/sm-strong, `md` a 16px
 * one with body/md-strong and `lg` a 20px one with heading/4, 4px apart in Text/Primary. Without a size an amount keeps
 * the cards' styles. ShopCurrencyAmount's `size` is another shape, the icon's px; one shape for both is a follow-up.
 */
export type ShopCatalogueAmountSize = 'sm' | 'md' | 'lg'

const MARK_PX: Record<ShopCatalogueAmountSize, number> = { sm: 12, md: 16, lg: 20 }

// Existing cart, outfit and checkout styles still target the shared price hooks on these elements (`shop-price` on
// every root, `shop-price__*` inside it).
/**
 * A credit amount: the coin, the compact figure, and "N Credits" for screen readers. `className` adds the
 * caller's styles to the wrapper; `coinClassName` sizes the coin from CSS instead of the default 15px. `colour` draws
 * the full-colour coin the cards use (shop/credits-coin) instead of the mark in the text colour. `full` writes the
 * exact, grouped figure ("1,250") in place of the compact one ("1.25K"), as a payment shows it. A `strike` (the price
 * before a sale) keeps the cards' struck look and takes no `size`: a size's rules would out-rank it.
 */
export function ShopCatalogueCreditsAmount({
  credits,
  testId,
  strike = false,
  className,
  coinClassName,
  colour = false,
  size,
  full = false
}: {
  credits: number
  testId?: string
  strike?: boolean
  className?: string
  coinClassName?: string
  colour?: boolean
  size?: ShopCatalogueAmountSize
  full?: boolean
}) {
  const markPx = coinClassName ? undefined : size ? MARK_PX[size] : 15
  // With the marks' tips on, the exact amount's title moves to the figure: the mark's own tip names the currency.
  const tips = useCurrencyTipsOn()
  const title = t('assetCard.credits', { count: credits })
  return (
    <span
      className={`${styles.credits} shop-price__credits${strike ? ` ${styles.was}` : ''}${className ? ` ${className}` : ''}`}
      data-testid={testId || undefined}
      data-size={strike ? undefined : size}
      title={tips ? undefined : title}
    >
      {strike ? null : (
        <CurrencyTip currency="credits">
          {(ref) =>
            colour ? (
              <img
                ref={ref}
                src={creditsCoin}
                alt=""
                aria-hidden="true"
                width={markPx}
                height={markPx}
                className={`${styles.mark} ${styles.coin} shop-price__mark ${coinClassName ?? ''}`.trim()}
              />
            ) : (
              <ShopCredits
                ref={ref}
                aria-hidden="true"
                size={markPx}
                className={`${styles.mark} shop-price__mark ${coinClassName ?? ''}`.trim()}
              />
            )
          }
        </CurrencyTip>
      )}
      <span aria-hidden title={tips ? title : undefined}>
        {full ? formatCreditsFull(credits) : formatCredits(credits)}
      </span>
      <span className={`${styles.unit} shop-sr`}>{t('assetCard.credits', { count: credits })}</span>
    </span>
  )
}

/** A MANA amount: its network's mark, the grouped figure and "MANA" for screen readers. `size` as for Credits. */
export function ShopCatalogueManaAmount({
  wei,
  network = 'polygon',
  testId,
  size,
  markSize
}: {
  wei: ManaWei
  network?: 'polygon' | 'ethereum'
  testId?: string
  size?: ShopCatalogueAmountSize
  /**
   * The MANA mark's size where it differs from the figure's: Figma's table-cell price draws the 20px (`lg`) mark
   * beside a `sm` figure. The figure's own size by default.
   */
  markSize?: ShopCatalogueAmountSize
}) {
  const amount = formatMana(wei, { group: true })
  const mark = markSize ?? size
  const tips = useCurrencyTipsOn()
  const title = `${amount} MANA`
  return (
    <span
      className={`${styles.mana} shop-price__mana`}
      data-testid={testId || undefined}
      data-size={size}
      title={tips ? undefined : title}
    >
      <ShopManaMark
        size={mark ? MARK_PX[mark] : 14}
        network={network}
        className={`${styles.mark} shop-price__mark`}
      />
      <span title={tips ? title : undefined}>{amount}</span>
      <span className={`${styles.unit} shop-sr`}> MANA</span>
    </span>
  )
}

/** A card's price. A Credits price shows only the Credits, never the MANA a web3 buyer could pay instead. */
export function ShopCataloguePrice({
  price,
  network
}: {
  price:
    | { kind: 'credits'; credits: number; compareAt: number | null; mana: ManaWei | null }
    | { kind: 'mana'; mana: ManaWei }
    | { kind: 'creditsUnavailable' | 'manaAtCheckout' | 'soldOut' | 'notForSale' }
  network?: 'polygon' | 'ethereum'
}) {
  // Under the tips the mark names its MANA on hover: the note on its checkout price moves to the text, so the two never
  // show on one hover.
  const tips = useCurrencyTipsOn()
  switch (price.kind) {
    case 'credits':
      return (
        <span
          className={`${styles.price} shop-price`}
          data-kind="credits"
          data-sale={price.compareAt ? '' : undefined}
          data-testid="card-price"
        >
          <ShopCatalogueCreditsAmount credits={price.credits} testId="card-price-now" />
          {price.compareAt ? (
            <ShopCatalogueCreditsAmount credits={price.compareAt} strike testId="card-price-was" />
          ) : null}
        </span>
      )
    case 'creditsUnavailable':
      return (
        <span
          className={`${styles.price} shop-price`}
          data-kind="credits-unavailable"
          data-testid="card-price-unavailable"
        >
          <GeneralWarning aria-hidden="true" size={14} />
          <span>{t('assetCard.creditsUnavailable')}</span>
        </span>
      )
    case 'mana':
      return (
        <span className={`${styles.price} shop-price`} data-kind="mana" data-testid="card-price">
          <ShopCatalogueManaAmount wei={price.mana} network={network} />
        </span>
      )
    case 'manaAtCheckout':
      return (
        <span
          className={`${styles.price} shop-price`}
          data-kind="mana-at-checkout"
          data-testid="card-price"
          title={tips ? undefined : t('assetCard.manaPriceOnPage')}
        >
          <ShopManaMark size={14} network={network} className={`${styles.mark} shop-price__mark`} />
          <span title={tips ? t('assetCard.manaPriceOnPage') : undefined}>{t('assetCard.manaOnly')}</span>
        </span>
      )
    case 'soldOut':
      return (
        <span
          className={`${styles.price} shop-price`}
          data-kind="sold-out"
          data-testid="card-sold-out"
        >
          {t('assetCard.soldOut')}
        </span>
      )
    case 'notForSale':
      return (
        <span
          className={`${styles.price} shop-price`}
          data-kind="not-for-sale"
          data-testid="card-nfs"
        >
          {t('assetCard.notForSale')}
        </span>
      )
  }
}
