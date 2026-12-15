// from: shop@3a322cf9:app/src/components/PaymentMethodStep/PaymentMethodStep.tsx, app/src/assets/payment/credits-coin.webp,
//       app/src/intl/en.json (buyModal)
// "Choose your payment method": Buy now's payment step for a buyer holding MANA. Two rows, Credits and MANA, and one
// Buy. The rows are CHECKBOXES, not radio buttons, because ticking both is how the buyer pays with Credits and MANA
// together, so the ticks are a set mapped onto the rails the dialog can settle:
//
//   {credits}        -> "credits"   the whole price from the Credits balance
//   {mana}           -> "mana"      the whole price in MANA, no Credit spent
//   {credits, mana}  -> "combined"  the Credits balance first, MANA for the rest
//
// A rail that cannot pay stays on screen, disabled, with the shortfall as its reason ("Not enough MANA"); a missing
// option would read as a bug next to the balances shown. Buy stays disabled until the ticks are a rail that settles.
// Ticking the second row when the two cannot pay together (the Credits cover it alone, so there is no split) moves the
// pick to that row instead of leaving both ticked over a disabled Buy.
import { ShopManaMark } from './ShopManaMark'
import { CurrencyTip } from '../../components/CurrencyTip/CurrencyTip'
import { GeneralCheck, GeneralClose } from '../../foundations/icons/general'
import { useEffect, useId, useRef, useState, type CSSProperties, type ReactNode } from 'react'

import { formatCredits, formatCreditsFull } from '../../../shop/checkout/lib/currency'
import { t } from '../../../shop/discovery/intl'
import { rarityCardPalette } from '../../../shop/discovery/lib/rarity'
import { formatMana, formatManaPrice, type ManaWei } from '../../../shop/model/money'
import type { MixedPayment } from '../../../shop/payment/presentation'
import creditsCoin from './assets/modal/payment-credits-coin.webp'
// The Credits coin in full colour, as the navbar and the item page draw it (Figma shop/credits-coin).
import creditsMark from '../../assets/credits-coin.svg'
import styles from './ShopPaymentMethodStep.module.css'

const TEXT = {
  title: 'Choose your payment method',
  close: 'Close',
  credits: 'Credits',
  creditsBalance: 'Credits Balance:',
  mana: 'Polygon MANA',
  manaBalance: 'Mana Balance:',
  notEnoughMana: 'Not enough MANA',
  notEnoughCredits: 'Not enough Credits',
  creditsAlone:
    "Your Credits don't cover this on their own. Tick MANA too to pay the rest with it.",
  manaAlone:
    "Your MANA doesn't cover this on its own. Tick Credits too to pay part of it with them.",
  buy: 'Buy',
  itemFallback: 'Item'
} as const

export type StepRail = 'credits' | 'mana' | 'combined'

/** The rails this purchase can settle on now; null where one cannot pay. */
export type StepRails = {
  /** The whole price from the Credits, at its whole-credit charge. */
  credits: { credits: number } | null
  /** The whole price in MANA. */
  mana: { manaWei: ManaWei } | null
  /** The Credits balance first (whole credits), MANA for the rest. */
  combined: MixedPayment | null
}

type Ticked = 'credits' | 'mana'

/** The rail a ticked set settles as, or null when that combination cannot pay. */
function railFor(picked: ReadonlySet<Ticked>, rails: StepRails): StepRail | null {
  const c = picked.has('credits')
  const m = picked.has('mana')
  if (c && m) return rails.combined ? 'combined' : null
  if (c) return rails.credits ? 'credits' : null
  if (m) return rails.mana ? 'mana' : null
  return null
}

/** What is ticked first: the buyer's earlier pick while it still pays, else the Credits when they pay, both when only the split does, MANA last. */
function seed(
  credits: boolean,
  combined: boolean,
  mana: boolean,
  earlier: StepRail | null = null
): Set<Ticked> {
  if (earlier === 'credits' && credits) return new Set<Ticked>(['credits'])
  if (earlier === 'mana' && mana) return new Set<Ticked>(['mana'])
  if (earlier === 'combined' && combined) return new Set<Ticked>(['credits', 'mana'])
  if (credits) return new Set<Ticked>(['credits'])
  if (combined) return new Set<Ticked>(['credits', 'mana'])
  if (mana) return new Set<Ticked>(['mana'])
  return new Set<Ticked>()
}

export type ShopPaymentMethodStepProps = {
  display: { name: string; thumbnail?: string; rarity?: string }
  categoryFlap?: ReactNode
  creator?: ReactNode
  /** The item's price in whole Credits. */
  priceCredits: number
  rails: StepRails
  /** What the item costs in MANA now (0n when unknown): the MANA row's amount when that row cannot pay. */
  priceManaWei: ManaWei
  /** The buyer's Credits balance, in whole credits; null when it could not be read. */
  balanceCredits: number | null
  /** The buyer's MANA balance. */
  manaBalanceWei: ManaWei
  /** The rail the ticks resolve to, each time they change: the dialog makes it the purchase's. */
  onPick(rail: StepRail | null): void
  /** What the buyer picked before the step was drawn again (after a failure): ticked again while it still pays. */
  initial?: StepRail | null
  /** Whether Buy can settle the picked rail now (priced, a wallet to sign): Buy waits otherwise. */
  ready: boolean
  onBuy(rail: StepRail): void
  onClose(): void
  /** Something to read before confirming, above Buy: a price that changed, what Buy waits for. */
  notice?: ReactNode
  /**
   * `false` inside a dialog whose own header holds the title, the balance and the close button (the web Shop's purchase
   * modal, Figma `shop-purchase-modal` item-mana): the step draws no heading or close button of its own, and the dialog
   * pads it. Defaults to `true`.
   */
  header?: boolean
}

export function ShopPaymentMethodStep(props: ShopPaymentMethodStepProps) {
  const { display, rails } = props
  const creditsShortId = useId()
  const hasCredits = !!rails.credits
  const hasMana = !!rails.mana
  const hasCombined = !!rails.combined
  const [picked, setPicked] = useState<Set<Ticked>>(() =>
    seed(hasCredits, hasCombined, hasMana, props.initial)
  )
  // The earlier pick also seeds a step that mounts before its rails are priced again; the buyer's own tick replaces it.
  const initial = useRef(props.initial ?? null)
  const creditsUsable = hasCredits || hasCombined
  // "Not enough Credits" only when that is what it is: a known balance below the price, not one that could not be read
  // or a Credits price that is out.
  const creditsShort =
    !creditsUsable && props.balanceCredits !== null && props.balanceCredits < props.priceCredits
  const manaUsable = hasMana || hasCombined

  // The rails follow the balances and the price as they resolve, so the ticks do too: one that stopped paying is
  // dropped, and an empty set is seeded again once a rail turns up (a set seeded before the balances landed is empty).
  useEffect(() => {
    setPicked((prev) => {
      const next = new Set(prev)
      if (next.has('credits') && !creditsUsable) next.delete('credits')
      if (next.has('mana') && !manaUsable) next.delete('mana')
      // Two ticks that no longer pay together (the Credits now cover it alone): the Credits, as the first pick would be.
      if (next.size === 2 && !hasCombined) next.delete('mana')
      if (next.size === 0)
        for (const r of seed(hasCredits, hasCombined, hasMana, initial.current)) next.add(r)
      // By content, not size: a swapped tick keeps the count.
      const same = next.size === prev.size && [...next].every((r) => prev.has(r))
      return same ? prev : next
    })
  }, [creditsUsable, manaUsable, hasCredits, hasMana, hasCombined])

  const rail = railFor(picked, rails)
  const onPick = useRef(props.onPick)
  onPick.current = props.onPick
  useEffect(() => onPick.current(rail), [rail])

  // Each row states its own leg: on the split, the Credits the balance gives and the MANA for the rest.
  const creditsLeg =
    rail === 'combined' && rails.combined
      ? rails.combined.credits
      : (rails.credits?.credits ?? props.priceCredits)
  const manaLeg =
    rail === 'combined' && rails.combined
      ? rails.combined.manaWei
      : (rails.mana?.manaWei ?? props.priceManaWei)

  const toggle = (r: Ticked) => {
    if (r === 'credits' ? !creditsUsable : !manaUsable) return
    initial.current = null
    setPicked((prev) => {
      if (prev.has(r)) {
        const next = new Set(prev)
        next.delete(r)
        return next
      }
      // Both ticked only when they pay together; otherwise the new tick is the pick.
      return prev.size > 0 && !hasCombined ? new Set<Ticked>([r]) : new Set<Ticked>([...prev, r])
    })
  }

  // One tick that cannot pay on its own while both together would: said, rather than a disabled Buy with no reason.
  const alone =
    rail === null && picked.size === 1 && hasCombined
      ? picked.has('credits')
        ? TEXT.creditsAlone
        : TEXT.manaAlone
      : null

  const tile = { '--pms-tile': rarityCardPalette(display.rarity).background } as CSSProperties
  const hasC = picked.has('credits')
  const hasM = picked.has('mana')
  return (
    <div
      className={styles.step}
      data-bare={props.header === false || undefined}
      data-testid="payment-method-step"
    >
      {props.header === false ? null : (
        <div className={styles.head}>
          <h2 className={styles.title}>{TEXT.title}</h2>
          <button
            type="button"
            className={styles.close}
            onClick={props.onClose}
            aria-label={TEXT.close}
            data-testid="buy-modal-close"
          >
            <GeneralClose aria-hidden="true" className={styles.closeIco} />
          </button>
        </div>
      )}

      <div className={styles.asset} data-testid="payment-method-asset">
        <div className={styles.thumb} style={tile}>
          {props.categoryFlap}
          {display.thumbnail ? <img src={display.thumbnail} alt="" /> : null}
        </div>
        <div className={styles.info}>
          <div>
            <p className={styles.name} title={display.name}>
              {display.name || TEXT.itemFallback}
            </p>
            {props.creator ? <div className={styles.creator}>{props.creator}</div> : null}
          </div>
          <div className={styles.assetPrice} data-testid="asset-price">
            <CurrencyTip currency="credits">
              {(ref) => <img ref={ref} src={creditsMark} alt="" aria-hidden="true" className={styles.assetPriceIco} />}
            </CurrencyTip>
            <span title={formatCreditsFull(props.priceCredits)} aria-hidden="true">
              {formatCredits(props.priceCredits)}
            </span>
            {/* The exact price with its unit, for assistive technology: the coin beside it is decorative. */}
            <span className={styles.srOnly}>{t('assetCard.credits', { count: props.priceCredits })}</span>
          </div>
        </div>
      </div>

      <div className={styles.options}>
        <button
          type="button"
          className={styles.row}
          role="checkbox"
          data-testid="pay-with-credits"
          data-selected={hasC}
          data-disabled={!creditsUsable}
          aria-disabled={!creditsUsable}
          aria-checked={hasC}
          aria-describedby={creditsShort ? creditsShortId : undefined}
          onClick={() => toggle('credits')}
        >
          <span className={styles.left}>
            <span className={styles.box} data-checked={hasC}>
              <GeneralCheck aria-hidden="true" className={styles.boxIco} />
            </span>
          </span>
          <span className={styles.content}>
            <span className={styles.infoGroup}>
              <span className={styles.logo}>
                <CurrencyTip currency="credits">
                  {(ref) => <img ref={ref} className={styles.creditsArt} src={creditsCoin} alt="" aria-hidden="true" />}
                </CurrencyTip>
              </span>
              <span className={styles.text}>
                <span className={styles.label}>{TEXT.credits}</span>
                <span className={styles.balance}>
                  {TEXT.creditsBalance}
                  <CurrencyTip currency="credits">
                    {(ref) => <img ref={ref} src={creditsMark} alt="" aria-hidden="true" className={styles.balanceIco} />}
                  </CurrencyTip>
                  <span
                    className={styles.balanceValue}
                    title={
                      props.balanceCredits === null
                        ? undefined
                        : formatCreditsFull(props.balanceCredits)
                    }
                  >
                    {props.balanceCredits === null ? '—' : formatCredits(props.balanceCredits)}
                  </span>
                </span>
              </span>
            </span>
            <span className={styles.priceCol}>
              <span className={styles.price}>
                <CurrencyTip currency="credits">
                  {(ref) => <img ref={ref} src={creditsMark} alt="" aria-hidden="true" className={styles.priceIco} />}
                </CurrencyTip>
                <span data-testid="pay-with-credits-amount" title={formatCreditsFull(creditsLeg)}>
                  {formatCredits(creditsLeg)}
                </span>
              </span>
            </span>
          </span>
        </button>
        {creditsShort ? (
          // Upstream draws no reason on this row; a reader still gets one. Outside the row, so it is its description and
          // not read again as part of its name.
          <span className={styles.srOnly} id={creditsShortId}>
            {TEXT.notEnoughCredits}
          </span>
        ) : null}

        <button
          type="button"
          className={styles.row}
          role="checkbox"
          data-testid="pay-with-mana"
          data-selected={hasM}
          data-disabled={!manaUsable}
          // Not natively disabled: a row that cannot pay stays reachable, and its name carries its reason ("Not enough MANA").
          aria-disabled={!manaUsable}
          aria-checked={hasM}
          onClick={() => toggle('mana')}
        >
          <span className={styles.left}>
            <span className={styles.box} data-checked={hasM}>
              <GeneralCheck aria-hidden="true" className={styles.boxIco} />
            </span>
          </span>
          <span className={styles.content}>
            <span className={styles.infoGroup}>
              <span className={styles.logo}>
                <ShopManaMark network="polygon" size={35.328} className={styles.manaArt} />
              </span>
              <span className={styles.text}>
                <span className={styles.label}>{TEXT.mana}</span>
                <span className={styles.balance}>
                  {TEXT.manaBalance}
                  <ShopManaMark network="polygon" size={13} className={styles.manaMini} />
                  <span className={styles.balanceValue}>
                    {formatMana(props.manaBalanceWei, { group: true, decimals: 2 })}
                  </span>
                </span>
              </span>
            </span>
            <span className={styles.priceCol}>
              {manaUsable ? (
                <span className={styles.price}>
                  <ShopManaMark network="polygon" size={24} className={styles.manaPriceIco} />
                  <span data-testid="pay-with-mana-amount">{formatManaPrice(manaLeg)}</span>
                </span>
              ) : (
                // The balance is short, said as the fact it is: the Shop quotes no MANA-to-Credits rate anywhere.
                <span className={styles.detail} data-testid="mana-shortfall-note">
                  {TEXT.notEnoughMana}
                </span>
              )}
            </span>
          </span>
        </button>
      </div>

      {props.notice ? (
        <div className={styles.notice} role="status">
          {props.notice}
        </div>
      ) : null}
      {alone ? (
        <div className={styles.notice} role="status" data-testid="payment-method-alone">
          {alone}
        </div>
      ) : null}

      <button
        type="button"
        className={styles.buy}
        data-testid="confirm-payment"
        disabled={rail === null || !props.ready}
        onClick={() => rail && props.onBuy(rail)}
      >
        {TEXT.buy}
      </button>
    </div>
  )
}
