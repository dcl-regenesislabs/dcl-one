// from: shop@32377959:app/src/components/Filters/Filters.tsx (+ Filters.styles.ts),
//       app/src/components/CategoryFilter/CategoryFilter.tsx (+ CategoryFilter.styles.ts)

import { useId, useState, type ReactNode } from 'react'

import { t } from '../../../shop/discovery/intl'
import type { FilterStatus } from '../../../shop/discovery/lib/urlFilters'
import { CATEGORIES, subCategoryLabel } from '../../../shop/discovery/lib/categories'
import {
  PRICE_SLIDER_MAX,
  PRICE_SLIDER_STEPS,
  priceToSliderPct,
  priceToSliderPos,
  sliderPosToPrice
} from '../../../shop/discovery/lib/price-slider'
import { RARITIES, rarityLabel } from '../../../shop/discovery/lib/rarity'

import { ShopCategoryGlyph as Icon } from './ShopCategoryGlyph'
import { Tooltip } from '../../components/Tooltip/Tooltip'
import { CheckboxLabel } from '../../components/CheckboxLabel/CheckboxLabel'
import { ShopCategoryFilter, ShopRarityFilter, ShopFilterSection } from './ShopCategoryFilter'
import styles from './ShopCatalogueFilters.module.css'

function TypeCheckbox({
  label,
  checked,
  onChange,
  testId
}: {
  label: string
  checked: boolean
  onChange: (v: boolean) => void
  testId: string
}) {
  return (
    <CheckboxLabel
      label={label}
      checked={checked}
      onCheckedChange={onChange}
      data-testid={testId}
    />
  )
}

type Option<T extends string = string> = readonly [value: T, label: string]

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
    <div role="radiogroup" aria-label={label}>
      {options.map(([v, text]) => (
        <label key={v} className={styles.filter_radio}>
          <input type="radio" name={name} checked={value === v} onChange={() => onChange(v)} />
          <span>{text}</span>
        </label>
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
  hideAll?: boolean
  hideStatus?: boolean
  /** Hides the price range, for a status whose items have no price (Not for sale). */
  hidePrice?: boolean
  collections?: boolean
  onCollections?: () => void
  creatorPicker?: { content: ReactNode; summary: string; selected: boolean }
  collectionPicker?: { content: ReactNode; summary: string; selected: boolean }
  collectionsTestId?: string
}

export function ShopCatalogueFilters(props: ShopCatalogueFiltersProps) {
  const { category, subCategory, priceMin, priceMax, rarities, status, smart, deals } = props
  const [openCategory, setOpenCategory] = useState(true)
  const [openPrice, setOpenPrice] = useState(true)
  const [openRarity, setOpenRarity] = useState(false)
  const [openStatus, setOpenStatus] = useState(true)
  // The Marketplace's filters start folded, so the sidebar opens as decentraland.org's; one already in use opens.
  const [openCreators, setOpenCreators] = useState(() => !!props.creatorPicker?.selected)
  const [openCollection, setOpenCollection] = useState(() => !!props.collectionPicker?.selected)
  const [openType, setOpenType] = useState(true)
  const [smartHintOpen, setSmartHintOpen] = useState(false)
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
    ['all', t('filter.statusAll')],
    ['male', t('itemDetail.genderMale')],
    ['female', t('itemDetail.genderFemale')],
    ['unisex', t('itemDetail.genderUnisex')]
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

  const categorySummary = props.collections
    ? t('categories.collections')
    : subCategory
      ? subCategoryLabel(subCategory)
      : category !== 'all'
        ? t(CATEGORIES.find((c) => c.key === category)?.labelKey ?? '')
        : ''
  const priceSummary = min != null || max != null ? `${priceMin || '0'}-${priceMax || '∞'}` : ''
  const raritySummary = RARITIES.filter((r) => rarities.includes(r))
    .map(rarityLabel)
    .join(', ')
  const typeSummary = [
    props.onDeals && deals ? t('filter.deals') : '',
    smart ? t('filter.smart') : '',
    props.onEmoteSound && props.emoteSound ? t('filter.emoteWithSound') : '',
    props.onEmoteProps && props.emoteProps ? t('filter.emoteWithProps') : ''
  ]
    .filter(Boolean)
    .join(', ')
  const statusSummary =
    status === 'on_sale'
      ? t('filter.onSale')
      : status === 'not_for_sale'
        ? t('filter.notForSale')
        : ''
  const minPct = priceToSliderPct(sliderMin)
  const maxPct = priceToSliderPct(sliderMax)

  return (
    <div className={styles.filters}>
      <ShopFilterSection
        title={t('assets.category')}
        open={openCategory}
        onToggle={() => setOpenCategory((o) => !o)}
        summary={categorySummary}
        desktopStatic
      >
        <ShopCategoryFilter
          category={category}
          subCategory={subCategory}
          onCategory={props.onCategory}
          onSub={props.onSub}
          hideNames={props.hideNames}
          hideAll={props.hideAll}
          collections={props.collections}
          onCollections={props.onCollections}
          collectionsTestId={props.collectionsTestId}
        />
      </ShopFilterSection>

      <hr className={styles.filter_divider} />

      {props.hidePrice ? null : (
        <>
          <ShopFilterSection
            title={t('filter.price')}
            open={openPrice}
            onToggle={() => setOpenPrice((o) => !o)}
            summary={priceSummary}
            desktopStatic
          >
            <div className={styles.filter_prices}>
              <label>
                <span>{t('assets.min')}</span>
                <span className={styles.filter_pricebox}>
                  <input
                    type="number"
                    min="0"
                    inputMode="numeric"
                    aria-label={t('assets.minPriceAria')}
                    placeholder="0"
                    value={drag.min !== undefined ? minText(drag.min) : priceMin}
                    onChange={(e) => props.onPriceMin(e.target.value)}
                  />
                </span>
              </label>
              <span className={styles.filter_to}>{t('assets.priceTo')}</span>
              <label>
                <span>{t('assets.max')}</span>
                <span className={styles.filter_pricebox}>
                  <input
                    type="number"
                    min="0"
                    inputMode="numeric"
                    aria-label={t('assets.maxPriceAria')}
                    placeholder="0"
                    value={drag.max !== undefined ? maxText(drag.max) : priceMax}
                    onChange={(e) => props.onPriceMax(e.target.value)}
                  />
                </span>
              </label>
            </div>
            <div
              className={styles.filter_slider}
              style={{
                ['--min-pct' as string]: `${minPct}%`,
                ['--max-pct' as string]: `${maxPct}%`
              }}
            >
              <span className={styles.filter_track} aria-hidden="true" />
              <span className={styles.filter_fill} aria-hidden="true" />
              <input
                type="range"
                min={0}
                max={PRICE_SLIDER_STEPS}
                value={priceToSliderPos(sliderMin)}
                aria-label={t('assets.minPriceSliderAria')}
                aria-valuetext={sliderMin.toLocaleString('en-US')}
                data-on-top={minPct >= 50 || undefined}
                onChange={(e) =>
                  setDrag((d) => ({
                    ...d,
                    min: Math.min(sliderPosToPrice(Number(e.target.value)), d.max ?? committedMax)
                  }))
                }
                onPointerUp={commitSlide}
                onKeyUp={commitSlide}
                onBlur={commitSlide}
              />
              <input
                type="range"
                min={0}
                max={PRICE_SLIDER_STEPS}
                value={priceToSliderPos(sliderMax)}
                aria-label={t('assets.maxPriceSliderAria')}
                aria-valuetext={sliderMax.toLocaleString('en-US')}
                onChange={(e) =>
                  setDrag((d) => ({
                    ...d,
                    max: Math.max(sliderPosToPrice(Number(e.target.value)), d.min ?? committedMin)
                  }))
                }
                onPointerUp={commitSlide}
                onKeyUp={commitSlide}
                onBlur={commitSlide}
              />
            </div>
            <div className={styles.filter_range}>
              <span>
                <Icon name="credits" size={16} />
                {sliderMin.toLocaleString('en-US')}
              </span>
              <span>
                <Icon name="credits" size={16} />
                {sliderMax.toLocaleString('en-US')}
              </span>
            </div>
          </ShopFilterSection>

          <hr className={styles.filter_divider} />
        </>
      )}

      <ShopFilterSection
        title={t('assets.rarity')}
        open={openRarity}
        onToggle={() => setOpenRarity((o) => !o)}
        summary={raritySummary}
        testId="sidebar-section-toggle"
      >
        <ShopRarityFilter rarities={rarities} onToggle={props.onToggleRarity} />
      </ShopFilterSection>

      <hr className={styles.filter_divider} />

      {props.hideStatus ? null : (
        <>
          <ShopFilterSection
            title={t('filter.status')}
            open={openStatus}
            onToggle={() => setOpenStatus((o) => !o)}
            summary={statusSummary}
          >
            <ShopStatusFilter status={status} onChange={props.onStatus} />
          </ShopFilterSection>
          <hr className={styles.filter_divider} />
        </>
      )}

      <ShopFilterSection
        title={t('filter.byType')}
        open={openType}
        onToggle={() => setOpenType((o) => !o)}
        summary={typeSummary}
      >
        {props.onDeals ? (
          <div className={styles.filter_typerow} data-testid="deals-row">
            <CheckboxLabel
              label={t('filter.deals')}
              checked={!!deals}
              onCheckedChange={props.onDeals}
              data-testid="deals-toggle"
            />
          </div>
        ) : null}
        <div className={styles.filter_typerow}>
          <CheckboxLabel
            checked={smart}
            onCheckedChange={props.onSmart}
            label={
              <span className={styles.filter_typename} data-kind="smart">
                <Icon name="smart" size={14} className={styles.filter_smart} />
                {t('filter.smart')}
              </span>
            }
          />
          {/* Outside the label, or tapping the hint would tick the box as well. */}
          <Tooltip label={t('filter.smartHint')} open={smartHintOpen} onOpenChange={setSmartHintOpen} keepInViewport>
            <button
              type="button"
              className={styles.filter_info}
              aria-label={t('filter.smartHint')}
              data-testid="smart-hint"
              onClick={() => setSmartHintOpen(true)}
            >
              <Icon name="info" size={12} />
            </button>
          </Tooltip>
        </div>
        {props.onEmoteSound ? (
          <TypeCheckbox
            label={t('filter.emoteWithSound')}
            checked={!!props.emoteSound}
            onChange={props.onEmoteSound}
            testId="emote-sound"
          />
        ) : null}
        {props.onEmoteProps ? (
          <TypeCheckbox
            label={t('filter.emoteWithProps')}
            checked={!!props.emoteProps}
            onChange={props.onEmoteProps}
            testId="emote-props"
          />
        ) : null}
      </ShopFilterSection>

      {/* The Marketplace's filters, which decentraland.org's Shop does not have, after the ones it does. */}
      {props.creatorPicker ? (
        <>
          <hr className={styles.filter_divider} />
          <ShopFilterSection
            title={t('picker.creators')}
            open={openCreators}
            onToggle={() => setOpenCreators((o) => !o)}
            summary={props.creatorPicker.summary}
          >
            {props.creatorPicker.content}
          </ShopFilterSection>
        </>
      ) : null}
      {props.collectionPicker ? (
        <>
          <hr className={styles.filter_divider} />
          <ShopFilterSection
            title={t('picker.collection')}
            open={openCollection}
            onToggle={() => setOpenCollection((o) => !o)}
            summary={props.collectionPicker.summary}
          >
            {props.collectionPicker.content}
          </ShopFilterSection>
        </>
      ) : null}

      {props.onBodyShape ? (
        <>
          <hr className={styles.filter_divider} />
          <ShopFilterSection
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
        </>
      ) : null}
      {props.onListingType ? (
        <>
          <hr className={styles.filter_divider} />
          <ShopFilterSection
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
        </>
      ) : null}
      {props.onEmotePlayMode ? (
        <>
          <hr className={styles.filter_divider} />
          <ShopFilterSection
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
        </>
      ) : null}
    </div>
  )
}
