// The web Shop's RESALE NAME filters (DCL-ONE Figma filter-names, 291px): the categories with NAMEs checked (the
// others lead to their own pages), the price in MANA (filter-price: Min and Max over the range slider) and More filters
// with the On Sale switch. The price is applied when Enter is pressed, the focus leaves it or a handle is let go; the
// page says whether a typed bound is valid.

import { useState, type ComponentType, type FormEvent } from 'react'

import { MaskIcon } from '../../../components/MaskIcon/MaskIcon'
import type { ShopCardLinkProps } from '../../../components/ShopCard/ShopCard'
import { FilterSwitchRow, ShopFilters } from '../../../components/ShopFilters/ShopFilters'
import { ShopFilterSection } from '../ShopCategoryFilter'
import { PriceRange } from '../../../components/PriceRange/PriceRange'
import chevronIcon from '../assets/names/web/filter-down-chevron.svg'
import wearablesIcon from '../assets/names/web/filter-wearables.svg'
import emotesIcon from '../assets/names/web/filter-emotes.svg'
import namesIcon from '../assets/names/web/filter-names-at.svg'
import landsIcon from '../assets/names/web/filter-lands.svg'
import manaIcon from '../assets/names/web/filter-mana.svg'
import styles from './ShopNamesFilters.module.css'

/** The slider's top, in MANA: a handle there sets no maximum. */
export const NAME_PRICE_SLIDER_MAX = 4_000_000
/** The price at the middle of the track: the first half is fine-grained, where most NAMEs are listed. */
const KNEE = 10_000
const HALF = 90
const STEPS = HALF * 2

/** Track position (0…180) → MANA: 0 to 10,000 in steps of 10 on the first half, up to 4,000,000 in 1,000s on the other. */
export function namePriceAt(position: number): number {
  const p = Math.max(0, Math.min(Math.round(position), STEPS))
  if (p <= HALF) return Math.round(((p / HALF) * KNEE) / 10) * 10
  return Math.round((KNEE + ((p - HALF) / HALF) * (NAME_PRICE_SLIDER_MAX - KNEE)) / 1000) * 1000
}

/** MANA → track position, the inverse of `namePriceAt`. */
export function namePricePosition(price: number): number {
  const v = Math.max(0, Math.min(price, NAME_PRICE_SLIDER_MAX))
  if (v <= KNEE) return Math.round((v / KNEE) * HALF)
  return HALF + Math.round(((v - KNEE) / (NAME_PRICE_SLIDER_MAX - KNEE)) * HALF)
}

export type ShopNamesFiltersProps = {
  /** Where the other categories lead: the collectibles grid on wearables and emotes, and the LAND page. */
  hrefs: { wearables: string; emotes: string; lands: string }
  linkComponent?: ComponentType<ShopCardLinkProps>
  /** The applied price bounds, in MANA, as typed ('' for none). */
  minPrice: string
  maxPrice: string
  onPrice: (range: { minPrice: string; maxPrice: string }) => void
  /** Why the typed bounds can't be applied, or null when they can. */
  priceProblem: (range: { minPrice: string; maxPrice: string }) => string | null
  /** The bounds as they are applied (trimmed, a bound that bounds nothing emptied); as typed without it. */
  normalizePrice?: (range: { minPrice: string; maxPrice: string }) => { minPrice: string; maxPrice: string }
  onSale: boolean
  onOnSale: (onSale: boolean) => void
}

export function ShopNamesFilters({
  hrefs,
  linkComponent,
  minPrice,
  maxPrice,
  onPrice,
  priceProblem,
  normalizePrice,
  onSale,
  onOnSale
}: ShopNamesFiltersProps) {
  const [openPrice, setOpenPrice] = useState(true)
  const Anchor = linkComponent ?? 'a'
  return (
    <ShopFilters className={styles.filters} data-testid="names-filters">
      <ShopFilterSection variant="filterSection" divider title="Shop All">
        <div className={styles.content}>
        <Anchor className={styles.collapsed} href={hrefs.wearables}>
          <span className={styles.collapsedTitle}>
            <MaskIcon src={wearablesIcon} size={16} />
            Wearables
          </span>
          <MaskIcon className={styles.chevron} src={chevronIcon} size={16} />
        </Anchor>
        <Anchor className={styles.collapsed} href={hrefs.emotes}>
          <span className={styles.collapsedTitle}>
            <MaskIcon src={emotesIcon} size={16} />
            Emotes
          </span>
          <MaskIcon className={styles.chevron} src={chevronIcon} size={16} />
        </Anchor>
        <span className={styles.item} data-selected="true" aria-current="page">
          <MaskIcon src={namesIcon} size={20} />
          <span className={styles.itemLabel}>NAMEs</span>
        </span>
        <Anchor className={styles.item} href={hrefs.lands}>
          <span className={styles.places} aria-hidden="true">
            <MaskIcon src={landsIcon} width="100%" height="100%" />
          </span>
          <span className={styles.itemLabel}>Lands</span>
        </Anchor>
        </div>
      </ShopFilterSection>
      <ShopFilterSection
        variant="filterSection"
        divider
        title="Price"
        open={openPrice}
        onToggle={() => setOpenPrice((o) => !o)}
      >
        <NamesPriceRange
          minPrice={minPrice}
          maxPrice={maxPrice}
          onPrice={onPrice}
          priceProblem={priceProblem}
          normalizePrice={normalizePrice}
        />
      </ShopFilterSection>
      <section className={styles.section}>
        <FilterSwitchRow
          label="On Sale"
          switchLabel="Only NAMEs on sale"
          checked={onSale}
          onChange={onOnSale}
          testId="names-on-sale"
        />
      </section>
    </ShopFilters>
  )
}

/**
 * price-range (product=web): Min and Max over the range slider and its two ends, in MANA. The boxes hold a draft;
 * it is applied as a whole when Enter is pressed, the focus leaves the range or a handle is let go. The form stays
 * mounted while the bounds change, so the box or handle in use keeps the focus.
 */
function NamesPriceRange({
  minPrice,
  maxPrice,
  onPrice,
  priceProblem,
  normalizePrice = (range) => range
}: Pick<ShopNamesFiltersProps, 'minPrice' | 'maxPrice' | 'onPrice' | 'priceProblem' | 'normalizePrice'>) {
  const [draft, setDraft] = useState({ minPrice, maxPrice })
  const [applied, setApplied] = useState({ minPrice, maxPrice })
  // The range this form last applied: when the bounds come back as that range, the boxes keep what was typed since.
  const [sent, setSent] = useState<{ minPrice: string; maxPrice: string } | null>(null)
  if (applied.minPrice !== minPrice || applied.maxPrice !== maxPrice) {
    // The bounds moved from outside (Back, a cleared chip): the boxes follow them.
    setApplied({ minPrice, maxPrice })
    // Any move of the bounds settles the range sent, so a later Back to that same range still reaches the boxes.
    setSent(null)
    if (sent?.minPrice !== minPrice || sent?.maxPrice !== maxPrice) setDraft({ minPrice, maxPrice })
  }
  const problem = priceProblem(draft)
  const apply = () => {
    if (problem) return
    const next = normalizePrice(draft)
    setDraft(next)
    if (next.minPrice === minPrice && next.maxPrice === maxPrice) return
    setSent(next)
    onPrice(next)
  }
  const amount = (text: string, fallback: number) => {
    const n = Number(text.trim().replaceAll(',', ''))
    return text.trim() && Number.isFinite(n) && n >= 0 ? n : fallback
  }
  const low = amount(draft.minPrice, 0)
  const high = amount(draft.maxPrice, NAME_PRICE_SLIDER_MAX)
  const shown = (n: number) => Math.min(n, NAME_PRICE_SLIDER_MAX).toLocaleString('en-US')
  const end = (n: number) => (
    <>
      <MaskIcon src={manaIcon} size={16} />
      {shown(n)}
    </>
  )
  return (
    <form
      className={styles.price}
      aria-label="Price in MANA"
      onSubmit={(e: FormEvent) => {
        e.preventDefault()
        apply()
      }}
      onBlur={(e) => {
        // A handle applies on its own blur (the slider's commit): applying here too would apply it twice.
        const target: EventTarget = e.target
        if (target instanceof HTMLInputElement && target.type === 'range') return
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) apply()
      }}
    >
      <PriceRange
        min={{
          label: 'Min',
          'aria-label': 'Minimum price in MANA',
          value: draft.minPrice,
          onChange: (value) => setDraft((d) => ({ ...d, minPrice: value }))
        }}
        max={{
          label: 'Max',
          'aria-label': 'Maximum price in MANA',
          value: draft.maxPrice,
          placeholder: NAME_PRICE_SLIDER_MAX.toLocaleString('en-US'),
          onChange: (value) => setDraft((d) => ({ ...d, maxPrice: value }))
        }}
        to="to"
        inputType="text"
        inputMode="decimal"
        error={problem ?? undefined}
        slider={{
          low: namePricePosition(low),
          high: namePricePosition(high),
          max: STEPS,
          lowLabel: 'Minimum price',
          highLabel: 'Maximum price',
          lowValueText: `${shown(low)} MANA`,
          highValueText: `${shown(high)} MANA`,
          onChange: (handle, position) => {
            const price = namePriceAt(position)
            setDraft((d) =>
              handle === 'low'
                ? { ...d, minPrice: price <= 0 ? '' : String(Math.min(price, high)) }
                : { ...d, maxPrice: price >= NAME_PRICE_SLIDER_MAX ? '' : String(Math.max(price, low)) }
            )
          },
          onCommit: () => apply()
        }}
        ends={[end(low), end(high)]}
      />
      {/* Enter submits the form; the button stays out of sight and out of the tab order. */}
      <button type="submit" hidden />
    </form>
  )
}
