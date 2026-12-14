// The search box's suggestions (DS searchbar-white, product=explorer, state=results-shop): a light panel under the field
// with the first items and the first collections that match, each row a thumbnail on its rarity's Light colour, the name
// with the typed words in bold (the host marks them) and "By {creator}", then "See all N results". While nothing has
// answered yet it says so, and with no match it says that (state=not-found). Rows left from an earlier text (`stale`)
// stay in place, disabled, until the current text's answer replaces them.
//
// An ARIA listbox the field drives as a combobox: the focus stays in the field, which owns the keys (the arrows move
// `active`, Enter picks it) and points at the active option. The HUD's cancel-layer stack closes the panel, never a key
// handled here. A press in the panel keeps the focus in the field (its mousedown does nothing), so a click picks a row.

import styles from './ShopSearchSuggestions.module.css'

export interface ShopSuggestion {
  id: string
  /** The name, the typed words in bold. */
  label: React.ReactNode
  /** The name as text (its tooltip, for a name cut short). */
  title: string
  /** "By {creator}". */
  sub?: string
  thumbnail?: string | null
  /** Its rarity, for the thumbnail's colour (base without one). */
  rarity?: string
  onPick: () => void
}

/** Whether the panel ends with See all: some rows, and a total that isn't zero. */
export const hasSeeAll = (items: readonly ShopSuggestion[], collections: readonly ShopSuggestion[], total: number | null): boolean =>
  items.length + collections.length > 0 && total !== 0

/** The option ids the panel draws, in order (items, collections, then See all): what the field's arrows move through. */
export function suggestionOptionIds(listbox: string, items: readonly ShopSuggestion[], collections: readonly ShopSuggestion[], total: number | null): string[] {
  return [...items, ...collections].map((_, i) => `${listbox}-option-${i}`).concat(hasSeeAll(items, collections, total) ? [`${listbox}-see-all`] : [])
}

export function ShopSearchSuggestions({
  id,
  query,
  items,
  collections,
  total,
  active,
  loading,
  stale,
  failed,
  onSeeAll,
  onRetry,
  className
}: {
  /** The listbox's id, which the field's aria-controls names. */
  id: string
  query: string
  items: readonly ShopSuggestion[]
  collections: readonly ShopSuggestion[]
  /** How many results See all leads to; null when that isn't known yet (See all then has no number). */
  total: number | null
  /** The active option's index in `suggestionOptionIds` order; -1 for none. */
  active: number
  loading: boolean
  /** The rows answer an earlier text: shown disabled. */
  stale: boolean
  failed: boolean
  onSeeAll: () => void
  onRetry: () => void
  className?: string
}): React.JSX.Element {
  const empty = items.length === 0 && collections.length === 0
  const ids = suggestionOptionIds(id, items, collections, total)
  const seeAllAt = hasSeeAll(items, collections, total) ? ids.length - 1 : -1
  const option = (row: ShopSuggestion, index: number): React.JSX.Element => (
    // Named in words, not from its parts: the bold match would split the name where it is read out.
    <div
      key={row.id}
      id={ids[index]}
      role="option"
      aria-selected={index === active}
      aria-disabled={stale || undefined}
      aria-label={row.sub != null ? `${row.title}, ${row.sub}` : row.title}
      title={row.title}
      className={styles.row}
      data-active={index === active || undefined}
      onClick={stale ? undefined : row.onPick}
    >
      <span className={styles.thumb} data-rarity={row.rarity ?? 'base'} aria-hidden="true">
        {row.thumbnail != null && <img src={row.thumbnail} alt="" loading="lazy" />}
      </span>
      <span className={styles.text} aria-hidden="true">
        <span className={styles.name}>{row.label}</span>
        {row.sub != null && <span className={styles.sub}>{row.sub}</span>}
      </span>
    </div>
  )
  return (
    <div
      id={id}
      className={`${styles.panel} ${className ?? ''}`.trim()}
      role="listbox"
      aria-label="Search suggestions"
      aria-busy={loading || stale || undefined}
      // A press here leaves the focus in the field: nothing blurs, and the click that follows picks its row.
      onMouseDown={(e) => e.preventDefault()}
    >
      {empty ? (
        failed ? (
          <p className={styles.note} role="alert">
            Couldn’t load suggestions.{' '}
            <button type="button" className={styles.retry} onClick={onRetry}>
              Retry
            </button>
          </p>
        ) : loading || stale ? (
          <p className={styles.note} role="status">
            Searching…
          </p>
        ) : (
          <p className={styles.note} role="status">
            No results for ‘{query}’
          </p>
        )
      ) : (
        <>
          <Section id={`${id}-items`} title="Items">
            {items.map((row, i) => option(row, i))}
          </Section>
          <Section id={`${id}-collections`} title="Collections">
            {collections.map((row, i) => option(row, items.length + i))}
          </Section>
          {seeAllAt >= 0 && (
            <div
              id={ids[seeAllAt]}
              role="option"
              aria-selected={active === seeAllAt}
              aria-disabled={stale || undefined}
              className={styles.seeAll}
              data-active={active === seeAllAt || undefined}
              onClick={stale ? undefined : onSeeAll}
            >
              {total == null ? 'See all results' : `See all ${total.toLocaleString('en-US')} ${total === 1 ? 'result' : 'results'}`}
            </div>
          )}
        </>
      )}
    </div>
  )
}

function Section({ id, title, children }: { id: string; title: string; children: React.ReactNode[] }): React.JSX.Element | null {
  if (children.length === 0) return null
  return (
    <div className={styles.section} role="group" aria-labelledby={id}>
      <div id={id} className={styles.header} role="presentation">
        {title}
      </div>
      {children}
    </div>
  )
}
