import { useId, useState, type ComponentType, type ReactNode } from 'react'
import { t } from '../../../shop/discovery/intl'
import { CATEGORIES, type Sub } from '../../../shop/discovery/lib/categories'
import { RARITIES, rarityColor, rarityLabel } from '../../../shop/discovery/lib/rarity'
import { MaskIcon } from '../../components/MaskIcon/MaskIcon'
import { FilterSection, ShopFilters, type FilterSectionProps } from '../../components/ShopFilters/ShopFilters'
import type { ShopCardLinkProps } from '../../components/ShopCard/ShopCard'
import { ShopCategoryGlyph as Icon } from './ShopCategoryGlyph'
import wearablesIcon from './assets/names/web/filter-wearables.svg'
import emotesIcon from './assets/names/web/filter-emotes.svg'
import namesIcon from './assets/names/web/filter-names-at.svg'
import landsIcon from './assets/names/web/filter-lands.svg'
import styles from './ShopCatalogueFilters.module.css'

/** The level-two group (Head, Accessories) a sub-category opens: the group itself, or the one holding the row. */
function groupOf(key: string | null): string | null {
  for (const top of CATEGORIES)
    for (const sub of top.subs ?? []) if (sub.subs && (sub.key === key || sub.subs.some((leaf) => leaf.key === key))) return sub.key
  return null
}

/** The category's key when it has rows of its own to open (Wearables, Emotes), else null. */
function openTop(category: string): string | null {
  return CATEGORIES.some((top) => top.key === category && top.subs) ? category : null
}

/**
 * The design system's shop-filters categories, for the content of a ShopFilterSection: filter-wearables and
 * filter-emotes (Head and Accessories inside Wearables are filter-sections of their own), then the NAMEs and Lands
 * menu items. Wearables and Emotes open and close as the Shop's on decentraland.org do: a closed one pressed opens and
 * picks it, an open one pressed closes and keeps the filter. Head and Accessories open as they are picked and close
 * as they are dropped. A row without children pressed again goes back to every category.
 */
export function ShopCategoryFilter({
  category,
  subCategory,
  onCategory,
  onSub,
  hideNames = false,
  collections = false,
  onCollections,
  collectionsTestId = 'filter-collections',
  lands,
  linkComponent,
  children
}: {
  category: string
  subCategory: string | null
  onCategory: (key: string) => void
  onSub: (key: string | null) => void
  hideNames?: boolean
  collections?: boolean
  onCollections?: () => void
  collectionsTestId?: string
  /** The Lands row's link. */
  lands?: { href: string }
  linkComponent?: ComponentType<ShopCardLinkProps>
  /** Rows after the categories, as ShopCategoryButton (My Items' My Creations, Lands and Bids). */
  children?: ReactNode
}) {
  // Which groups are open is its own state, apart from the filter, so an open group can be closed. It starts with the
  // browsed category open, and Head or Accessories open when the filter is one of them or of their rows (a shared
  // link, Back).
  const [expandedKey, setExpandedKey] = useState<string | null>(() => openTop(category))
  const [expandedSubKey, setExpandedSubKey] = useState<string | null>(() => groupOf(subCategory))
  // The filter changing (a pick here, a search, Back, another of My Items' sections) opens the groups that hold its
  // row: another category starts over as on first load, so only the browsed category is open; another sub-category
  // opens the browsed category again and its own group, so a row picked from outside never sits in a category closed
  // by hand. Only a change does: a group closed by hand stays closed while the filter stays, or as it is dropped.
  const [seen, setSeen] = useState({ category, subCategory })
  if (seen.category !== category || seen.subCategory !== subCategory) {
    setSeen({ category, subCategory })
    const group = groupOf(subCategory)
    if (seen.category !== category) {
      setExpandedKey(openTop(category))
      setExpandedSubKey(group)
    } else if (subCategory) {
      setExpandedKey(openTop(category))
      if (group) setExpandedSubKey(group)
    }
  }

  const clickTop = (key: string) => {
    // With Collections shown (the Creator page), a category pressed goes back to it, open.
    if (collections) {
      onCategory(key)
      setExpandedKey(key)
      return
    }
    const willOpen = expandedKey !== key
    if (willOpen && key !== category) onCategory(key)
    setExpandedKey(willOpen ? key : null)
  }
  // A sub-category pressed is picked, or dropped if it was; Head and Accessories open as they are picked and close as
  // they are dropped.
  const clickSub = (sub: Sub) => {
    const drop = subCategory === sub.key
    onSub(drop ? null : sub.key)
    if (sub.subs) setExpandedSubKey(drop ? null : sub.key)
  }

  const Anchor = linkComponent ?? 'a'
  const topIcon: Record<string, string> = { wearable: wearablesIcon, emote: emotesIcon }
  return (
    <div className={styles.fs_content} data-testid="category-filter">
      {CATEGORIES.filter((top) => top.key !== 'all' && !(hideNames && top.key === 'names')).map((top) => {
        const browsing = !collections && top.key === category
        if (!top.subs) {
          return (
            <button
              key={top.key}
              type="button"
              className={styles.fs_item}
              data-selected={browsing || undefined}
              aria-pressed={browsing}
              onClick={() => onCategory(browsing ? 'all' : top.key)}
            >
              {top.key === 'names' ? <MaskIcon src={namesIcon} size={20} /> : null}
              <span className={styles.fs_label}>{t(top.labelKey)}</span>
            </button>
          )
        }
        return (
          <FilterSectionGroup
            key={top.key}
            icon={topIcon[top.key] ? <MaskIcon src={topIcon[top.key]!} size={16} /> : null}
            label={t(top.labelKey)}
            open={expandedKey === top.key}
            selected={browsing && !subCategory}
            onClick={() => clickTop(top.key)}
          >
            {top.subs.map((sub) =>
              sub.subs ? (
                <FilterSectionGroup
                  key={sub.key}
                  icon={<Icon name={sub.icon} size={16} />}
                  label={t(sub.labelKey)}
                  open={expandedSubKey === sub.key}
                  selected={subCategory === sub.key}
                  onClick={() => clickSub(sub)}
                >
                  {sub.subs.map((leaf) => (
                    <button
                      key={leaf.key}
                      type="button"
                      className={styles.fs_item}
                      data-selected={subCategory === leaf.key || undefined}
                      aria-pressed={subCategory === leaf.key}
                      onClick={() => onSub(subCategory === leaf.key ? null : leaf.key)}
                    >
                      <Icon name={leaf.icon} size={20} />
                      <span className={styles.fs_label}>{t(leaf.labelKey)}</span>
                    </button>
                  ))}
                </FilterSectionGroup>
              ) : (
                <button
                  key={sub.key}
                  type="button"
                  className={styles.fs_item}
                  data-selected={subCategory === sub.key || undefined}
                  aria-pressed={subCategory === sub.key}
                  onClick={() => clickSub(sub)}
                >
                  <Icon name={sub.icon} size={20} />
                  <span className={styles.fs_label}>{t(sub.labelKey)}</span>
                </button>
              )
            )}
          </FilterSectionGroup>
        )
      })}
      {lands ? (
        <Anchor className={styles.fs_item} href={lands.href}>
          <ShopCategoryLandsIcon />
          <span className={styles.fs_label}>{t('categories.lands')}</span>
        </Anchor>
      ) : null}
      {onCollections ? (
        <button
          type="button"
          className={styles.fs_item}
          data-testid={collectionsTestId}
          data-selected={collections || undefined}
          aria-pressed={collections}
          onClick={onCollections}
        >
          <span className={styles.fs_label}>{t('categories.collections')}</span>
        </button>
      ) : null}
      {children}
    </div>
  )
}

/**
 * A category with its own rows inside the shop-filters categories (filter-wearables, filter-emotes, and Head and
 * Accessories inside Wearables): the filter-section header (a 16px icon, the body/sm-strong label and the 16px
 * chevron), then its rows space/16 in. `selected` is the design's selected header, the category being browsed.
 */
function FilterSectionGroup({
  icon,
  label,
  open,
  selected,
  onClick,
  children
}: {
  icon: ReactNode
  label: string
  open: boolean
  selected: boolean
  onClick: () => void
  children: ReactNode
}) {
  const id = useId()
  return (
    <div className={styles.fs_group}>
      <button
        type="button"
        className={styles.fs_head}
        data-selected={selected || undefined}
        aria-pressed={selected}
        aria-expanded={open}
        aria-controls={id}
        onClick={onClick}
      >
        <span className={styles.fs_title}>
          {icon}
          {label}
        </span>
        <Icon
          name="chevron-down"
          size={16}
          className={open ? [styles.category_chev, styles.category_chev__open].join(' ') : styles.category_chev}
        />
      </button>
      <div id={id} className={styles.filter_collapse} data-open={open || undefined} inert={!open || undefined}>
        <div className={styles.filter_inner}>
          <div className={styles.fs_rows}>{children}</div>
        </div>
      </div>
    </div>
  )
}

export function ShopFilterSection(
  props:
    | {
        /** `default` is the catalogue's own section, with no divider. */
        variant?: 'default'
        title: string
        open: boolean
        onToggle: () => void
        summary?: string
        testId?: string
        children: ReactNode
      }
    | ({
        /** The design system's filter-section, the shared FilterSection (`divider` ends it with its line). */
        variant: 'filterSection'
      } & FilterSectionProps)
) {
  const id = useId()
  // FilterSection takes the props as they are, leaving `variant` aside.
  if (props.variant === 'filterSection') return <FilterSection {...props} />
  const { title, open, onToggle, summary, testId, children } = props
  return (
    <section className={styles.filter_section}>
      <button
        type="button"
        className={styles.filter_head}
        aria-expanded={open}
        aria-controls={id}
        onClick={onToggle}
        data-testid={testId}
      >
        <span className={styles.filter_title}>{title}</span>
        <Icon
          name="chevron-down"
          size={24}
          className={
            open
              ? [styles.category_chev, styles.category_chev__open].join(' ')
              : styles.category_chev
          }
        />
      </button>
      {!open && summary ? <p className={styles.filter_summary}>{summary}</p> : null}
      <div
        id={id}
        inert={!open || undefined}
        className={styles.filter_collapse}
        data-open={open || undefined}
      >
        <div className={styles.filter_inner}>{children}</div>
      </div>
    </section>
  )
}

export function ShopRarityFilter({
  rarities,
  onToggle
}: {
  rarities: readonly string[]
  onToggle: (r: string) => void
}) {
  return (
    <div
      className={styles.filter_rarities}
      role="group"
      aria-label={t('assets.rarity')}
      data-testid="rarity-filter"
    >
      {RARITIES.map((r) => {
        const selected = rarities.includes(r)
        return (
          <button
            key={r}
            data-rarity={r}
            type="button"
            className={styles.filter_rarity}
            aria-pressed={selected}
            onClick={() => onToggle(r)}
            data-testid="rarity-filter-check"
          >
            <span className={styles.filter_swatch} style={{ background: rarityColor(r) }}>
              {selected ? <Icon name="check" size={16} /> : null}
            </span>
            <span>{rarityLabel(r)}</span>
          </button>
        )
      })}
    </div>
  )
}
/** The Lands row's 20px navbar/places, for another LAND row (My Items'): its pin inset in the box as the design's. */
export function ShopCategoryLandsIcon() {
  return (
    <span className={styles.fs_places} aria-hidden="true">
      <MaskIcon src={landsIcon} width="100%" height="100%" />
    </span>
  )
}
/** A filters column laid out as the design's shop-filters: its sections stacked, each closed by its divider. */
export function ShopFilterSidebar({ children, testId }: { children: ReactNode; testId?: string }) {
  return <ShopFilters data-testid={testId}>{children}</ShopFilters>
}
/** A bold/menu-item row after ShopCategoryFilter's categories: a 20px icon and its label, pressed while shown. */
export function ShopCategoryButton({
  icon,
  label,
  selected,
  onClick
}: {
  icon?: ReactNode
  label: string
  selected: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      className={styles.fs_item}
      data-selected={selected || undefined}
      aria-pressed={selected}
      onClick={onClick}
    >
      {icon}
      <span className={styles.fs_label}>{label}</span>
    </button>
  )
}
