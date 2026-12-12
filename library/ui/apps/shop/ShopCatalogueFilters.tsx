// from: shop@32377959:app/src/components/Filters/Filters.tsx (+ Filters.styles.ts),
//       app/src/components/CategoryFilter/CategoryFilter.tsx (+ CategoryFilter.styles.ts)

import { useId, useState, type ComponentType, type FocusEvent, type KeyboardEvent } from 'react'

import { t } from '../../../shop/discovery/intl'
import type { FilterStatus } from '../../../shop/discovery/lib/urlFilters'
import {
  PRICE_SLIDER_MAX,
  PRICE_SLIDER_STEPS,
  priceToSliderPos,
  sliderPosToPrice
} from '../../../shop/discovery/lib/price-slider'
import { RARITIES, rarityLabel } from '../../../shop/discovery/lib/rarity'

import {
  BackpackBody,
  BackpackGenderFemale,
  BackpackGenderMale,
  BackpackGenderUnisex
} from '../../foundations/icons/backpack'
import type { IconProps } from '../../foundations/icons/types'

import { ShopCategoryGlyph as Icon } from './ShopCategoryGlyph'
import type { ShopCardLinkProps } from '../../components/ShopCard/ShopCard'
import { RadioLabel } from '../../components/RadioLabel/RadioLabel'
import { FilterSwitchRow, ShopFilters } from '../../components/ShopFilters/ShopFilters'
import { EditorSmartOutline } from '../../foundations/icons/editor'
import { PriceRange } from '../../components/PriceRange/PriceRange'
import { ShopCategoryFilter, ShopRarityFilter, ShopFilterSection } from './ShopCategoryFilter'
import styles from './ShopCatalogueFilters.module.css'

type Option<T extends string = string> = readonly [value: T, label: string, icon?: ComponentType<IconProps>]

/** One choice of several, in the Status filter's radios. */
function RadioGroup<T extends string>({
  label,
  value,
  options,
  onChange
}: {
  label: string
  value: T
  options: readonly Option<T>[]
  onChange: (v: T) => void
}) {
  const name = useId()
  return (
    <div role="radiogroup" aria-label={label} className={styles.filter_radios}>
      {options.map(([v, text, OptionIcon]) => (
        <RadioLabel
          key={v}
          className={styles.filter_radio}
          label={
            <>
              {OptionIcon ? <OptionIcon size={20} aria-hidden="true" className={styles.filter_radio_icon} /> : null}
              {text}
            </>
          }
          name={name}
          value={v}
          checked={value === v}
          onChange={() => onChange(v)}
        />
      ))}
    </div>
  )
}

export function ShopStatusFilter({
  status,
  onChange
}: {
  status: FilterStatus
  onChange: (status: FilterStatus) => void
}) {
  return (
    <RadioGroup<FilterStatus>
      label={t('filter.status')}
      value={status}
      onChange={onChange}
      options={[
        ['all', t('filter.statusAll')],
        ['on_sale', t('filter.onSale')],
        ['not_for_sale', t('filter.notForSale')]
      ]}
    />
  )
}

/** A section's summary: the picked option, nothing while it shows everything. */
function optionLabel(options: readonly Option[], value: string | undefined): string {
  return value && value !== 'all' ? (options.find(([v]) => v === value)?.[1] ?? '') : ''
}

export type ShopCatalogueFiltersProps = {
  category: string
  subCategory: string | null
  onCategory: (key: string) => void
  onSub: (key: string | null) => void
  priceMin: string
  priceMax: string
  onPriceMin: (v: string) => void
  onPriceMax: (v: string) => void
  rarities: string[]
  onToggleRarity: (r: string) => void
  bodyShape?: string
  onBodyShape?: (v: string) => void
  listingType?: string
  onListingType?: (v: string) => void
  status: FilterStatus
  onStatus: (s: FilterStatus) => void
  smart: boolean
  onSmart: (v: boolean) => void
  deals?: boolean
  onDeals?: (v: boolean) => void
  /** The emote attributes, offered while browsing emotes (the handlers' presence shows them). */
  emotePlayMode?: string
  onEmotePlayMode?: (v: string) => void
  emoteSound?: boolean
  onEmoteSound?: (v: boolean) => void
  emoteProps?: boolean
  onEmoteProps?: (v: boolean) => void
  hideNames?: boolean
  hideStatus?: boolean
  /** Hides the price range, for a status whose items have no price (Not for sale). */
  hidePrice?: boolean
  collections?: boolean
  onCollections?: () => void
  collectionsTestId?: string
  /** The Lands row under Shop All, which leads to the LAND page. */
  landsHref?: string
  linkComponent?: ComponentType<ShopCardLinkProps>
}

export function ShopCatalogueFilters(props: ShopCatalogueFiltersProps) {
  const { category, subCategory, priceMin, priceMax, rarities, status, smart, deals } = props
  const [openPrice, setOpenPrice] = useState(true)
  const [openRarity, setOpenRarity] = useState(false)
  const [openStatus, setOpenStatus] = useState(true)
  const [openBodyShape, setOpenBodyShape] = useState(
    () => !!props.bodyShape && props.bodyShape !== 'all'
  )
  const [openSaleType, setOpenSaleType] = useState(
    () => !!props.listingType && props.listingType !== 'all'
  )
  const [openPlayMode, setOpenPlayMode] = useState(
    () => !!props.emotePlayMode && props.emotePlayMode !== 'all'
  )
  const bodyShapeOptions: Option[] = [
    ['all', t('filter.statusAll'), BackpackBody],
    ['male', t('itemDetail.genderMale'), BackpackGenderMale],
    ['female', t('itemDetail.genderFemale'), BackpackGenderFemale],
    ['unisex', t('itemDetail.genderUnisex'), BackpackGenderUnisex]
  ]
  const saleTypeOptions: Option[] = [
    ['all', t('filter.statusAll')],
    ['primary', t('filter.primary')],
    ['secondary', t('filter.secondary')]
  ]
  const playModeOptions: Option[] = [
    ['all', t('filter.statusAll')],
    ['simple', t('filter.emotePlayOnce')],
    ['loop', t('filter.emoteLoop')]
  ]
  const min = priceMin && !Number.isNaN(Number(priceMin)) ? Number(priceMin) : undefined
  const max = priceMax && !Number.isNaN(Number(priceMax)) ? Number(priceMax) : undefined
  const [drag, setDrag] = useState<{ min?: number; max?: number }>({})
  const committedMin = min != null ? Math.min(min, PRICE_SLIDER_MAX) : 0
  const committedMax = max != null ? Math.min(max, PRICE_SLIDER_MAX) : PRICE_SLIDER_MAX
  const sliderMin = drag.min ?? committedMin
  const sliderMax = drag.max ?? committedMax
  const minText = (n: number) => (n <= 0 ? '' : String(n))
  const maxText = (n: number) => (n >= PRICE_SLIDER_MAX ? '' : String(n))
  const commitSlide = () => {
    if (drag.min === undefined && drag.max === undefined) return
    if (drag.min !== undefined) props.onPriceMin(minText(drag.min))
    if (drag.max !== undefined) props.onPriceMax(maxText(drag.max))
    setDrag({})
  }
  // The fields show a dragged handle's price, else the typed one. The inverted-pair message judges those, and waits
  // for the entry to settle: each keystroke applies, so typing a Max of 100 over a Min of 50 passes through 1 and 10,
  // which must not interrupt a screen reader. A keystroke holds the message back; focus leaving the price range (not
  // moving from one field to the other, which is how a pair gets fixed) or an Enter lets it show. So do bounds that
  // arrive from outside (Back/Forward, a cleared chip). The props trail the keystrokes (a host's URL catches up in a
  // transition), so the fields keep what they sent and not brought back yet: props with one of those are the typing's
  // echo, and props with anything else came from outside. A handle has nothing to announce: it stops at the other one,
  // so it never leaves the pair inverted. Two known limits, neither reachable today:
  // - Values repeat, so an echo can't say which keystroke it answers, and the queue drains up to its first match. When
  //   a host merges the echoes of a repeated value (1, 10, back to 1, answered by one "1"), the later entries stay. An
  //   outside change to one of them while the same field keeps focus then shows when focus leaves, not at once.
  // - A host that normalises a value ("010" back as "10") would read as outside. useUrlFilters keeps the raw text.
  const [settled, setSettled] = useState(true)
  const [seen, setSeen] = useState({ min: priceMin, max: priceMax })
  const [sent, setSent] = useState<{ min: readonly string[]; max: readonly string[] }>({ min: [], max: [] })
  if (priceMin !== seen.min || priceMax !== seen.max) {
    const echo = (waiting: readonly string[], now: string, before: string) => now === before || waiting.includes(now)
    const after = (waiting: readonly string[], now: string) => waiting.slice(waiting.indexOf(now) + 1)
    setSeen({ min: priceMin, max: priceMax })
    if (echo(sent.min, priceMin, seen.min) && echo(sent.max, priceMax, seen.max)) {
      setSent({
        min: priceMin === seen.min ? sent.min : after(sent.min, priceMin),
        max: priceMax === seen.max ? sent.max : after(sent.max, priceMax)
      })
    } else {
      setSent({ min: [], max: [] })
      setSettled(true)
    }
  }
  const minShown = drag.min !== undefined ? minText(drag.min) : priceMin
  const maxShown = drag.max !== undefined ? maxText(drag.max) : priceMax
  const amount = (text: string) => (text && !Number.isNaN(Number(text)) ? Number(text) : undefined)
  const low = amount(minShown)
  const high = amount(maxShown)
  const inverted = low != null && high != null && low > high
  const settleOnLeave = (event: FocusEvent<HTMLDivElement>) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setSettled(true)
  }
  const settleOnEnter = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') setSettled(true)
  }

  const priceSummary = min != null || max != null ? `${priceMin || '0'}-${priceMax || '∞'}` : ''
  const raritySummary = RARITIES.filter((r) => rarities.includes(r))
    .map(rarityLabel)
    .join(', ')
  const statusSummary =
    status === 'on_sale'
      ? t('filter.onSale')
      : status === 'not_for_sale'
        ? t('filter.notForSale')
        : ''
  // The design's shop-filters: each section a filter-section closed by its divider; the on/off filters close the
  // panel as menu items with a switch (On Sale and SMART in the design; Deals and the emote attributes here too).
  return (
    <ShopFilters>
        <ShopFilterSection
          variant="filterSection"
          divider
          title={t('categories.shopAll')}
          // The design's Shop All has no chevron: always open, and pressed it goes back to every category, as the Shop's
          // Shop All row does on decentraland.org.
          onPick={() => props.onCategory('all')}
          picked={category === 'all' && !props.collections}
          testId="shop-all"
        >
          <ShopCategoryFilter
            category={category}
            subCategory={subCategory}
            onCategory={props.onCategory}
            onSub={props.onSub}
            hideNames={props.hideNames}
            collections={props.collections}
            onCollections={props.onCollections}
            collectionsTestId={props.collectionsTestId}
            lands={props.landsHref ? { href: props.landsHref } : undefined}
            linkComponent={props.linkComponent}
          />
        </ShopFilterSection>

      {props.hidePrice
        ? null
        : (
            <ShopFilterSection
              variant="filterSection"
              divider
              title={t('filter.price')}
              open={openPrice}
              onToggle={() => setOpenPrice((o) => !o)}
              summary={priceSummary}
            >
              <div className={styles.filter_price} onBlur={settleOnLeave}>
                <PriceRange
                  min={{
                    label: t('assets.min'),
                    'aria-label': t('assets.minPriceAria'),
                    value: minShown,
                    onChange: (value) => {
                      setSettled(false)
                      setSent((s) => ({ ...s, min: [...s.min, value] }))
                      props.onPriceMin(value)
                    },
                    onKeyDown: settleOnEnter
                  }}
                  max={{
                    label: t('assets.max'),
                    'aria-label': t('assets.maxPriceAria'),
                    value: maxShown,
                    onChange: (value) => {
                      setSettled(false)
                      setSent((s) => ({ ...s, max: [...s.max, value] }))
                      props.onPriceMax(value)
                    },
                    onKeyDown: settleOnEnter
                  }}
                  to={t('assets.priceTo')}
                  error={settled && inverted ? t('assets.priceInverted') : undefined}
                  slider={{
                    low: priceToSliderPos(sliderMin),
                    high: priceToSliderPos(sliderMax),
                    max: PRICE_SLIDER_STEPS,
                    lowLabel: t('assets.minPriceSliderAria'),
                    highLabel: t('assets.maxPriceSliderAria'),
                    lowValueText: sliderMin.toLocaleString('en-US'),
                    highValueText: sliderMax.toLocaleString('en-US'),
                    // A handle that reaches the other one takes its exact price: a typed bound can fall between two
                    // steps of the slider, and rounding it to a step would filter on a price nobody chose.
                    onChange: (handle, position) =>
                      setDrag((d) => {
                        if (handle === 'low') {
                          const ceiling = d.max ?? committedMax
                          const price = position >= priceToSliderPos(ceiling) ? ceiling : sliderPosToPrice(position)
                          return { ...d, min: Math.min(price, ceiling) }
                        }
                        const floor = d.min ?? committedMin
                        const price = position <= priceToSliderPos(floor) ? floor : sliderPosToPrice(position)
                        return { ...d, max: Math.max(price, floor) }
                      }),
                    onCommit: commitSlide
                  }}
                  ends={[
                    <>
                      <Icon name="credits" size={16} />
                      {sliderMin.toLocaleString('en-US')}
                    </>,
                    <>
                      <Icon name="credits" size={16} />
                      {sliderMax.toLocaleString('en-US')}
                    </>
                  ]}
                />
              </div>
            </ShopFilterSection>
          )}

        <ShopFilterSection
          variant="filterSection"
          divider
          title={t('assets.rarity')}
          open={openRarity}
          onToggle={() => setOpenRarity((o) => !o)}
          summary={raritySummary}
          testId="sidebar-section-toggle"
        >
          <ShopRarityFilter rarities={rarities} onToggle={props.onToggleRarity} />
        </ShopFilterSection>

      {props.hideStatus
        ? null
        : (
            <ShopFilterSection
              variant="filterSection"
              divider
              title={t('filter.status')}
              open={openStatus}
              onToggle={() => setOpenStatus((o) => !o)}
              summary={statusSummary}
            >
              <ShopStatusFilter status={status} onChange={props.onStatus} />
            </ShopFilterSection>
          )}

      {props.onBodyShape
        ? (
            <ShopFilterSection
              variant="filterSection"
              divider
              title={t('itemDetail.bodyShape')}
              open={openBodyShape}
              onToggle={() => setOpenBodyShape((o) => !o)}
              summary={optionLabel(bodyShapeOptions, props.bodyShape)}
            >
              <RadioGroup
                label={t('itemDetail.bodyShape')}
                value={props.bodyShape ?? 'all'}
                options={bodyShapeOptions}
                onChange={props.onBodyShape}
              />
            </ShopFilterSection>
          )
        : null}
      {props.onListingType
        ? (
            <ShopFilterSection
              variant="filterSection"
              divider
              title={t('filter.saleType')}
              open={openSaleType}
              onToggle={() => setOpenSaleType((o) => !o)}
              summary={optionLabel(saleTypeOptions, props.listingType)}
            >
              <RadioGroup
                label={t('filter.saleType')}
                value={props.listingType ?? 'all'}
                options={saleTypeOptions}
                onChange={props.onListingType}
              />
            </ShopFilterSection>
          )
        : null}
      {props.onEmotePlayMode
        ? (
            <ShopFilterSection
              variant="filterSection"
              divider
              title={t('filter.emotePlayMode')}
              open={openPlayMode}
              onToggle={() => setOpenPlayMode((o) => !o)}
              summary={optionLabel(playModeOptions, props.emotePlayMode)}
            >
              <RadioGroup
                label={t('filter.emotePlayMode')}
                value={props.emotePlayMode ?? 'all'}
                options={playModeOptions}
                onChange={props.onEmotePlayMode}
              />
            </ShopFilterSection>
          )
        : null}

        {props.onDeals ? (
          <FilterSwitchRow label={t('filter.deals')} checked={!!deals} onChange={props.onDeals} testId="deals-toggle" />
        ) : null}
        <FilterSwitchRow
          icon={<EditorSmartOutline size={20} aria-hidden="true" />}
          label={t('filter.smart')}
          upper
          checked={smart}
          onChange={props.onSmart}
          testId="smart-toggle"
        />
        {props.onEmoteSound ? (
          <FilterSwitchRow
            label={t('filter.emoteWithSound')}
            checked={!!props.emoteSound}
            onChange={props.onEmoteSound}
            testId="emote-sound"
          />
        ) : null}
        {props.onEmoteProps ? (
          <FilterSwitchRow
            label={t('filter.emoteWithProps')}
            checked={!!props.emoteProps}
            onChange={props.onEmoteProps}
            testId="emote-props"
          />
        ) : null}
    </ShopFilters>
  )
}
