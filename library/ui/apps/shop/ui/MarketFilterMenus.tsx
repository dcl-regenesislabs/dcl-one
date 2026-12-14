// The in-world Shop's FILTERS popovers for LAND and RESALE NAME (Figma, Explorer 2.0 annex: the LAND list 15993:2153 and
// the NAMEs list 15993:2400), drawn as the catalogue's FILTERS popover is (ShopFilters.module.css). They set the web
// Shop's own LAND and NAME browse filters, so the same choices list the same LAND and NAMEs: the LAND filters are the web
// Shop's (Land type Parcels / Estates, Status All / On Sale / For Rent / Not for Sale), and both price in MANA on the web
// LAND browse's MANA scale, which is what the index filters by. Each change applies at once (a typed bound on Enter or
// blur, a slider on release); an outside click closes it. Escape is the host's, as for the catalogue's popover.

import { useEffect, useRef, useState, type ReactNode } from 'react'
import { LAND_PRICE_SLIDER_MAX, LAND_PRICE_SLIDER_STEPS, landPriceToSliderPos, landSliderPosToPrice } from '@shop/land/priceSlider'
import { ShopManaMark } from '@dcl/one-ui'
import styles from './ShopFilters.module.css'

/** What LAND to list by its orders: `unlisted` is LAND with no open sale order. */
export type LandMenuStatus = 'all' | 'sale' | 'rent' | 'unlisted'
/** `land` is parcels and estates alike. */
export type LandMenuCategory = 'land' | 'parcel' | 'estate'

/** The LAND filters the popover edits: the web Shop's LAND browse filters of the same names. Amounts as typed. */
export interface LandMenuValues {
  status: LandMenuStatus
  category: LandMenuCategory
  minPrice: string
  maxPrice: string
  minEstateSize: string
  maxEstateSize: string
  adjacentToRoad: boolean
  minDistanceToPlaza: string
  maxDistanceToPlaza: string
}

/** The RESALE NAME filters: the web Shop's NAME browse filters of the same names. Amounts as typed. */
export interface NameMenuValues {
  onlyOnSale: boolean
  minPrice: string
  maxPrice: string
}

const LAND_STATUSES: readonly { id: LandMenuStatus; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'sale', label: 'On Sale' },
  { id: 'rent', label: 'For Rent' },
  { id: 'unlisted', label: 'Not for Sale' }
]

/** The plaza distances Near a plaza spans, in parcels (the web Shop's 1 to 10, after upstream's LocationFilter). */
export const PLAZA_DISTANCE_MIN = 1
export const PLAZA_DISTANCE_MAX = 10

/** The estate sizes the slider steps through, in parcels; its top end is no bound. */
const ESTATE_SIZE_LADDER: readonly number[] = [1, 2, 3, 4, 5, 6, 8, 10, 15, 20, 30, 50, 75, 100, 150, 200, 300, 500, 1000]
const ESTATE_SIZE_MAX = ESTATE_SIZE_LADDER[ESTATE_SIZE_LADDER.length - 1]!

/** A non-negative amount typed or kept in a filter, or null for none (empty, malformed or negative). */
const amountOf = (text: string): number | null => {
  const n = Number(text)
  return text.trim() !== '' && /^(\d+(\.\d*)?|\.\d+)$/.test(text.trim()) && Number.isFinite(n) && n >= 0 ? n : null
}

/**
 * A typed amount as the filters keep it ("12", "0.5"; ".5" is "0.5" and "5." is "5"), "" for none, or null when it is
 * no amount the query takes: malformed, or past `decimals` places (MANA's 18).
 */
function normalized(text: string, decimals: number): string | null {
  const t = text.trim()
  if (t === '') return ''
  const m = /^(\d*)(?:\.(\d*))?$/.exec(t)
  if (m == null || (m[1] === '' && (m[2] ?? '') === '')) return null
  const whole = (m[1] ?? '').replace(/^0+(?=\d)/, '') || '0'
  const frac = (m[2] ?? '').replace(/0+$/, '')
  if (frac.length > decimals) return null
  return frac === '' ? whole : `${whole}.${frac}`
}

/** A normalized amount as said aloud: its whole part grouped by thousands, its fraction exact ("2,400.000000000000000001"). */
const spokenAmount = (amount: string): string => {
  const [whole = '0', frac] = amount.split('.')
  const grouped = whole.replace(/\B(?=(\d{3})+(?!\d))/g, ',')
  return frac ? `${grouped}.${frac}` : grouped
}

/** A normalized amount at 10^-18 precision, so two bounds compare as the query reads them. */
const scaled = (amount: string): bigint => {
  const [whole, frac = ''] = amount.split('.')
  return BigInt(whole || '0') * 10n ** 18n + BigInt((frac + '0'.repeat(18)).slice(0, 18))
}

/** The popover's frame: closes on a press outside it (or outside its toggle, its parent's other child). */
function Menu({ label, className, onClose, children }: { label: string; className?: string; onClose: () => void; children: ReactNode }): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const onDown = (e: MouseEvent): void => {
      const t = e.target as Node
      if (ref.current == null || ref.current.contains(t) || (ref.current.parentElement?.contains(t) ?? false)) return
      // a bound still being typed applies on blur: blur it before the popover goes, so the press does not lose it
      const active = document.activeElement
      if (active instanceof HTMLElement && ref.current.contains(active)) active.blur()
      onClose()
    }
    document.addEventListener('mousedown', onDown)
    return () => document.removeEventListener('mousedown', onDown)
  }, [onClose])
  return (
    <div ref={ref} className={`${styles.menu} ${styles.listMenu} ${className ?? ''}`.trim()} role="dialog" aria-label={label}>
      {children}
    </div>
  )
}

function Check({ label, checked, onChange }: { label: string; checked: boolean; onChange: (on: boolean) => void }): React.JSX.Element {
  return (
    <button type="button" role="checkbox" aria-checked={checked} className={styles.choice} onClick={() => onChange(!checked)}>
      <span className={styles.box} aria-hidden="true" />
      {label}
    </button>
  )
}

/** The LAND popover: Land type, Status, Price (none for For Rent or Not for Sale), Estate size and Location. */
export function LandFilterMenu({
  filters,
  onChange,
  onClose,
  className
}: {
  filters: LandMenuValues
  onChange: (patch: Partial<LandMenuValues>) => void
  onClose: () => void
  className?: string
}): React.JSX.Element {
  const nearPlaza = filters.minDistanceToPlaza !== '' || filters.maxDistanceToPlaza !== ''
  // Upstream's Parcels / Estates: at most one ticked, none means both.
  const pickType = (type: Exclude<LandMenuCategory, 'land'>, on: boolean): void => onChange({ category: on ? type : 'land' })
  return (
    <Menu label="Filters" className={className} onClose={onClose}>
      <section className={styles.section}>
        <span className={styles.label}>Land type</span>
        <Check label="Parcels" checked={filters.category === 'parcel'} onChange={(on) => pickType('parcel', on)} />
        <Check label="Estates" checked={filters.category === 'estate'} onChange={(on) => pickType('estate', on)} />
      </section>
      <section className={styles.section} role="radiogroup" aria-label="Status">
        <span className={styles.label}>Status</span>
        {LAND_STATUSES.map((s) => (
          <button
            key={s.id}
            type="button"
            role="radio"
            aria-checked={filters.status === s.id}
            className={styles.choice}
            // a status with no price section drops the price bounds, so going back to one does not reapply them
            onClick={() => onChange(s.id === 'rent' || s.id === 'unlisted' ? { status: s.id, minPrice: '', maxPrice: '' } : { status: s.id })}
          >
            <span className={styles.radio} aria-hidden="true" />
            {s.label}
          </button>
        ))}
      </section>
      {/* A sale price range: none for LAND not for sale, and none for rentals, whose daily rates the LAND index does
          not filter by (its price bounds read the sale order). */}
      {filters.status !== 'unlisted' && filters.status !== 'rent' && (
        <section className={styles.section}>
          <span className={styles.label}>Price</span>
          <ManaRange min={filters.minPrice} max={filters.maxPrice} onChange={(minPrice, maxPrice) => onChange({ minPrice, maxPrice })} />
        </section>
      )}
      {filters.category !== 'parcel' && (
        <section className={styles.section}>
          <span className={styles.label}>Estate size (parcels)</span>
          <LadderRange
            min={filters.minEstateSize}
            max={filters.maxEstateSize}
            ladder={ESTATE_SIZE_LADDER}
            what="estate size"
            ends={[String(ESTATE_SIZE_LADDER[0]), `${ESTATE_SIZE_MAX.toLocaleString('en-US')}+`]}
            onChange={(minEstateSize, maxEstateSize) => onChange({ minEstateSize, maxEstateSize })}
          />
        </section>
      )}
      <section className={styles.section}>
        <span className={styles.label}>Location</span>
        <Check label="Adjacent to road" checked={filters.adjacentToRoad} onChange={(adjacentToRoad) => onChange({ adjacentToRoad })} />
        <Check
          label="Near a plaza"
          checked={nearPlaza}
          onChange={(on) =>
            onChange(on ? { minDistanceToPlaza: String(PLAZA_DISTANCE_MIN), maxDistanceToPlaza: String(PLAZA_DISTANCE_MAX) } : { minDistanceToPlaza: '', maxDistanceToPlaza: '' })
          }
        />
        {nearPlaza && (
          <PlazaDistance
            min={amountOf(filters.minDistanceToPlaza) ?? PLAZA_DISTANCE_MIN}
            max={amountOf(filters.maxDistanceToPlaza) ?? PLAZA_DISTANCE_MAX}
            onChange={(min, max) => onChange({ minDistanceToPlaza: String(min), maxDistanceToPlaza: String(max) })}
          />
        )}
      </section>
    </Menu>
  )
}

/** The RESALE NAME popover: Price, then On Sale (off lists the NAMEs not on sale too). */
export function NameFilterMenu({
  filters,
  onChange,
  onClose,
  className
}: {
  filters: NameMenuValues
  onChange: (patch: Partial<NameMenuValues>) => void
  onClose: () => void
  className?: string
}): React.JSX.Element {
  return (
    <Menu label="Filters" className={className} onClose={onClose}>
      <section className={styles.section}>
        <span className={styles.label}>Price</span>
        <ManaRange min={filters.minPrice} max={filters.maxPrice} onChange={(minPrice, maxPrice) => onChange({ minPrice, maxPrice })} />
      </section>
      <section className={styles.section}>
        <Check label="On Sale" checked={filters.onlyOnSale} onChange={(onlyOnSale) => onChange({ onlyOnSale })} />
      </section>
    </Menu>
  )
}

/**
 * Two typed bounds (Enter or blur applies one) over a two-handle slider (a release applies it). A bound past the other
 * clears that other one, so the range never inverts; a handle at an end is no bound.
 */
function RangeField({
  min,
  max,
  what,
  decimal,
  toPos,
  toAmount,
  steps,
  top,
  ends,
  valueText,
  onChange
}: {
  min: string
  max: string
  /** Names the fields and handles: "price", "estate size". */
  what: string
  /** Whether a bound may have decimals (a MANA price) or is whole (parcels). */
  decimal: boolean
  toPos: (amount: number) => number
  toAmount: (pos: number) => number
  steps: number
  /** The slider's top amount, which stands for no maximum. */
  top: number
  ends: [ReactNode, ReactNode]
  /** What a screen reader hears for a handle's amount ("2,500 MANA", "8 parcels"). */
  valueText: (amount: string) => string
  onChange: (min: string, max: string) => void
}): React.JSX.Element {
  const [lo, setLo] = useState(min)
  const [hi, setHi] = useState(max)
  useEffect(() => setLo(min), [min])
  useEffect(() => setHi(max), [max])
  const clean = (text: string): string => (decimal ? text.replace(/[^\d.]/g, '') : text.replace(/[^\d]/g, ''))
  const places = decimal ? 18 : 0
  const commit = (nextLo = lo, nextHi = hi): void => {
    // an amount the query would not take falls back to the bound kept before it; a zero minimum is no minimum
    let a = normalized(nextLo, places) ?? min
    let b = normalized(nextHi, places) ?? max
    // zero is no bound on either side, as the queries read it
    if (a !== '' && scaled(a) === 0n) a = ''
    if (b !== '' && scaled(b) === 0n) b = ''
    // the bound typed last wins: one past the other clears it (compared as the query reads them)
    if (a !== '' && b !== '' && scaled(a) > scaled(b)) {
      if (a !== min) b = ''
      else a = ''
    }
    setLo(a)
    setHi(b)
    if (a !== min || b !== max) onChange(a, b)
  }
  const loPos = toPos(amountOf(lo) ?? 0)
  const hiPos = amountOf(hi) == null ? steps : toPos(amountOf(hi)!)
  const label = what.charAt(0).toUpperCase() + what.slice(1)
  return (
    <div className={styles.price}>
      <div className={styles.bounds}>
        <input className={styles.input} inputMode={decimal ? 'decimal' : 'numeric'} placeholder="Min" aria-label={`Minimum ${what}`} value={lo} onChange={(e) => setLo(clean(e.target.value))} onBlur={() => commit()} onKeyDown={(e) => e.key === 'Enter' && commit()} />
        <span className={styles.to}>to</span>
        <input className={styles.input} inputMode={decimal ? 'decimal' : 'numeric'} placeholder="Max" aria-label={`Maximum ${what}`} value={hi} onChange={(e) => setHi(clean(e.target.value))} onBlur={() => commit()} onKeyDown={(e) => e.key === 'Enter' && commit()} />
      </div>
      <div className={styles.track} style={{ '--lo': `${(loPos / steps) * 100}%`, '--hi': `${(hiPos / steps) * 100}%` } as React.CSSProperties}>
        <input
          type="range"
          className={styles.thumb}
          min={0}
          max={steps}
          value={loPos}
          aria-label={`${label} minimum slider`}
          aria-valuetext={amountOf(lo) == null ? 'No minimum' : valueText(spokenAmount(normalized(lo, places) ?? lo))}
          onChange={(e) => {
            const pos = Math.min(Number(e.target.value), hiPos)
            // meeting the maximum takes its exact amount: its step would round a typed 2,400.5 onto 2,500
            setLo(pos >= hiPos && hi !== '' ? hi : pos === 0 ? '' : String(toAmount(pos)))
          }}
          onPointerUp={() => commit()}
          onKeyUp={() => commit()}
        />
        <input
          type="range"
          className={styles.thumb}
          min={0}
          max={steps}
          value={hiPos}
          aria-label={`${label} maximum slider`}
          aria-valuetext={amountOf(hi) == null ? 'No maximum' : valueText(spokenAmount(normalized(hi, places) ?? hi))}
          onChange={(e) => {
            const pos = Math.max(Number(e.target.value), loPos)
            // meeting the minimum takes its exact amount, as above
            setHi(pos <= loPos && lo !== '' ? lo : pos >= steps || toAmount(pos) >= top ? '' : String(toAmount(pos)))
          }}
          onPointerUp={() => commit()}
          onKeyUp={() => commit()}
        />
      </div>
      <div className={styles.ends}>
        <span>{ends[0]}</span>
        <span>{ends[1]}</span>
      </div>
    </div>
  )
}

/** A MANA price range over the web LAND browse's 0 to 4,000,000 MANA scale. */
function ManaRange({ min, max, onChange }: { min: string; max: string; onChange: (min: string, max: string) => void }): React.JSX.Element {
  return (
    <RangeField
      min={min}
      max={max}
      what="price"
      decimal
      toPos={landPriceToSliderPos}
      toAmount={landSliderPosToPrice}
      steps={LAND_PRICE_SLIDER_STEPS}
      top={LAND_PRICE_SLIDER_MAX}
      valueText={(amount) => `${amount} MANA`}
      ends={[
        <>
          <ShopManaMark size={12} network="ethereum" />0
        </>,
        <>
          <ShopManaMark size={12} network="ethereum" />
          {LAND_PRICE_SLIDER_MAX.toLocaleString('en-US')}
        </>
      ]}
      onChange={onChange}
    />
  )
}

/** A whole-number range over a ladder of amounts (its first step is the bottom, its last no maximum). */
function LadderRange({
  min,
  max,
  ladder,
  what,
  ends,
  onChange
}: {
  min: string
  max: string
  ladder: readonly number[]
  what: string
  ends: [ReactNode, ReactNode]
  onChange: (min: string, max: string) => void
}): React.JSX.Element {
  // a ladder of n amounts has n + 1 positions: 0 is no minimum, n no maximum, and i (1..n-1) the ladder's i-th amount
  const steps = ladder.length
  const toPos = (amount: number): number => {
    if (amount <= 0) return 0
    const i = ladder.findIndex((step) => step >= amount)
    return i < 0 ? steps : i + 1
  }
  const toAmount = (pos: number): number => (pos <= 0 ? 0 : (ladder[Math.min(pos, steps) - 1] ?? ladder[steps - 1]!))
  return (
    <RangeField
      min={min}
      max={max}
      what={what}
      decimal={false}
      toPos={toPos}
      toAmount={toAmount}
      steps={steps}
      top={ladder[steps - 1]!}
      ends={ends}
      valueText={(amount) => `${amount} ${amount === '1' ? 'parcel' : 'parcels'}`}
      onChange={onChange}
    />
  )
}

/** Near a plaza's distance, in parcels: a two-handle slider over 1 to 10, applied on release. */
function PlazaDistance({ min, max, onChange }: { min: number; max: number; onChange: (min: number, max: number) => void }): React.JSX.Element {
  const [lo, setLo] = useState(min)
  const [hi, setHi] = useState(max)
  useEffect(() => setLo(min), [min])
  useEffect(() => setHi(max), [max])
  const span = PLAZA_DISTANCE_MAX - PLAZA_DISTANCE_MIN
  const commit = (): void => {
    if (lo !== min || hi !== max) onChange(lo, hi)
  }
  return (
    <div className={styles.price} role="group" aria-label="Distance from a plaza (parcels)">
      <span className={styles.distance}>Distance from a plaza (parcels)</span>
      <div className={styles.track} style={{ '--lo': `${((lo - PLAZA_DISTANCE_MIN) / span) * 100}%`, '--hi': `${((hi - PLAZA_DISTANCE_MIN) / span) * 100}%` } as React.CSSProperties}>
        <input type="range" className={styles.thumb} min={PLAZA_DISTANCE_MIN} max={PLAZA_DISTANCE_MAX} value={lo} aria-label="Minimum distance from a plaza" aria-valuetext={`${lo} ${lo === 1 ? 'parcel' : 'parcels'}`} onChange={(e) => setLo(Math.min(Number(e.target.value), hi))} onPointerUp={commit} onKeyUp={commit} />
        <input type="range" className={styles.thumb} min={PLAZA_DISTANCE_MIN} max={PLAZA_DISTANCE_MAX} value={hi} aria-label="Maximum distance from a plaza" aria-valuetext={`${hi} ${hi === 1 ? 'parcel' : 'parcels'}`} onChange={(e) => setHi(Math.max(Number(e.target.value), lo))} onPointerUp={commit} onKeyUp={commit} />
      </div>
      <div className={styles.ends}>
        <span>{lo}</span>
        <span>{hi}</span>
      </div>
    </div>
  )
}
