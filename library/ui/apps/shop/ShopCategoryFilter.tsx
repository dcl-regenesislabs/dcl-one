import { useEffect, useId, useState, type ComponentType, type ReactNode } from 'react'
import { t } from '../../../shop/discovery/intl'
import { CATEGORIES, type Sub, type Top } from '../../../shop/discovery/lib/categories'
import { RARITIES, rarityColor, rarityLabel } from '../../../shop/discovery/lib/rarity'
import type { ShopCardLinkProps } from '../../components/ShopCard/ShopCard'
import { ShopCategoryGlyph as Icon } from './ShopCategoryGlyph'
import styles from './ShopCatalogueFilters.module.css'

function parentOfLeaf(key: string | null): string | null {
  for (const top of CATEGORIES)
    for (const sub of top.subs ?? []) if (sub.subs?.some((leaf) => leaf.key === key)) return sub.key
  return null
}

export function ShopCategoryFilter({
  category,
  subCategory,
  onCategory,
  onSub,
  hideNames = false,
  hideAll = false,
  collections = false,
  onCollections,
  title,
  extraLabel,
  collectionsTestId = 'filter-collections'
}: {
  category: string
  subCategory: string | null
  onCategory: (key: string) => void
  onSub: (key: string | null) => void
  hideNames?: boolean
  hideAll?: boolean
  collections?: boolean
  onCollections?: () => void
  /** A heading above the list (My Items' "Items"). */
  title?: string
  /** The `onCollections` entry's label (My Items' "My Creations"); "Collections" by default. */
  extraLabel?: string
  collectionsTestId?: string
}) {
  const [expandedKey, setExpandedKey] = useState<string | null>(() =>
    CATEGORIES.some((top) => top.key === category && top.subs) ? category : null
  )
  const [expandedSubKey, setExpandedSubKey] = useState<string | null>(() =>
    parentOfLeaf(subCategory)
  )

  useEffect(() => {
    // A category with sub-categories opens them; any other (another page's section, none) closes the open one.
    if (CATEGORIES.some((top) => top.key === category && top.subs)) setExpandedKey(category)
    else setExpandedKey(null)
    const parent = parentOfLeaf(subCategory)
    if (parent) setExpandedSubKey(parent)
  }, [category, subCategory])

  const clickSub = (sub: Sub) => {
    onSub(subCategory === sub.key ? null : sub.key)
    if (sub.subs) setExpandedSubKey((prev) => (prev === sub.key ? null : sub.key))
  }
  const clickTop = (top: Top) => {
    if (top.subs) {
      const willOpen = expandedKey !== top.key
      if (willOpen) onCategory(top.key)
      setExpandedKey(willOpen ? top.key : null)
    } else {
      onCategory(top.key)
      setExpandedKey(null)
    }
  }

  return (
    <div className={styles.categories} data-testid="category-filter">
      {title ? <h2 className={styles.category_title}>{title}</h2> : null}
      {CATEGORIES.filter(
        (top) => !(hideAll && top.key === 'all') && !(hideNames && top.key === 'names')
      ).map((top) => {
        const open = expandedKey === top.key && !!top.subs
        const selected = !collections && top.key === category && !subCategory
        return (
          <div key={top.key} className={styles.category_group}>
            <button
              type="button"
              className={styles.category_cat}
              data-selected={selected || undefined}
              data-expanded={open || undefined}
              aria-expanded={top.subs ? open : undefined}
              aria-pressed={selected}
              onClick={() => clickTop(top)}
            >
              <span>{t(top.labelKey)}</span>
              {top.expandable ? (
                <Icon
                  name="chevron-down"
                  size={24}
                  className={
                    open
                      ? [styles.category_chev, styles.category_chev__open].join(' ')
                      : styles.category_chev
                  }
                />
              ) : null}
            </button>
            {top.subs ? (
              <div
                className={styles.category_subs}
                data-open={open || undefined}
                inert={!open || undefined}
              >
                <div className={styles.category_subsinner}>
                  {top.subs.map((sub) => {
                    const subOpen = expandedSubKey === sub.key && !!sub.subs
                    return (
                      <div key={sub.key}>
                        <button
                          type="button"
                          className={styles.category_sub}
                          data-active={subCategory === sub.key || undefined}
                          aria-pressed={subCategory === sub.key}
                          onClick={() => clickSub(sub)}
                        >
                          <span className={styles.category_left}>
                            <Icon name={sub.icon} size={24} />
                            <span className={styles.category_label}>{t(sub.labelKey)}</span>
                          </span>
                          {sub.expandable ? (
                            <Icon
                              name="chevron-down"
                              size={24}
                              className={
                                subOpen
                                  ? [styles.category_chev, styles.category_chev__open].join(' ')
                                  : styles.category_chev
                              }
                            />
                          ) : null}
                        </button>
                        {sub.subs ? (
                          <div
                            className={styles.category_subs}
                            data-open={subOpen || undefined}
                            inert={!subOpen || undefined}
                          >
                            <div className={styles.category_subsinner}>
                              {sub.subs.map((leaf) => (
                                <button
                                  key={leaf.key}
                                  type="button"
                                  className={[styles.category_sub, styles.category_sub__leaf].join(
                                    ' '
                                  )}
                                  data-active={subCategory === leaf.key || undefined}
                                  aria-pressed={subCategory === leaf.key}
                                  onClick={() => onSub(subCategory === leaf.key ? null : leaf.key)}
                                >
                                  <span className={styles.category_left}>
                                    <Icon name={leaf.icon} size={24} />
                                    <span className={styles.category_label}>
                                      {t(leaf.labelKey)}
                                    </span>
                                  </span>
                                </button>
                              ))}
                            </div>
                          </div>
                        ) : null}
                      </div>
                    )
                  })}
                </div>
              </div>
            ) : null}
          </div>
        )
      })}
      {onCollections ? (
        <div className={styles.category_group}>
          <button
            type="button"
            className={styles.category_cat}
            data-testid={collectionsTestId}
            data-selected={collections || undefined}
            aria-pressed={collections}
            onClick={onCollections}
          >
            <span>{extraLabel ?? t('categories.collections')}</span>
          </button>
        </div>
      ) : null}
    </div>
  )
}

export function ShopFilterSection({
  title,
  open,
  onToggle,
  summary,
  desktopStatic,
  testId,
  children
}: {
  title: string
  open: boolean
  onToggle: () => void
  summary?: string
  desktopStatic?: boolean
  testId?: string
  children: ReactNode
}) {
  const id = useId()
  return (
    <section className={styles.filter_section} data-static={desktopStatic || undefined}>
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
        inert={(!open && !desktopStatic) || undefined}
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
export function ShopFilterSidebar({ children, testId }: { children: ReactNode; testId?: string }) {
  return (
    <div data-testid={testId} className={styles.filters}>
      {children}
    </div>
  )
}
export function ShopCategoryActions({ children }: { children: ReactNode }) {
  return <div className={styles.categories}>{children}</div>
}
export function ShopCategoryButton({
  label,
  selected,
  onClick
}: {
  label: string
  selected: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      className={styles.category_cat}
      data-selected={selected || undefined}
      aria-pressed={selected}
      onClick={onClick}
    >
      {label}
    </button>
  )
}
export function ShopCategoryLink({
  href,
  Link,
  children
}: {
  href: string
  Link: ComponentType<ShopCardLinkProps>
  children: ReactNode
}) {
  return (
    <Link className={styles.category_cat} href={href}>
      {children}
    </Link>
  )
}
