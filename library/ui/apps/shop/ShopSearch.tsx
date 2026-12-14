// Figma searchbar-semi-transparent (DCL ONE Design System, product=web): the field at `lg` (40px `md/mobile` on a
// phone), and under it the panel of its open states on bg/surface-overlay with elevation/menu-blur:
// - `results-shop`: label/sm-caps section headings and results-asset-entry rows, then "See all" in action/primary;
// - `history`: "Recent searches" with "Clear all", each 36px row a visited icon, the term and its remove cross;
// - `not-found`: one centred line.
// Popular searches, facets and creators are the Shop's own sections, drawn in the same type and spacing.

import { useId, type KeyboardEventHandler, type ReactNode, type Ref } from 'react'
import { t } from '../../../shop/discovery/intl'
import { SearchBar } from '../../components/SearchBar/SearchBar'
import { GeneralClose, GeneralSearch, GeneralVisited } from '../../foundations/icons/general'
import styles from './ShopSearch.module.css'

export type ShopSearchRow = {
  id: string
  kind: 'facet' | 'item' | 'collection' | 'creator' | 'see-all' | 'recent' | 'popular'
  section: string
  label: ReactNode
  title?: string
  sub?: string
  thumb?: ReactNode
  /**
   * An item or collection row as the host draws it, a ResultsAssetEntry: shown in place of `thumb`, `label` and `sub`.
   * The option around it gives it its hover and keyboard-active state.
   */
  entry?: ReactNode
  activate: (via: 'click' | 'keyboard') => void
}

type ShopSearchProps = {
  className?: string
  inputRef: Ref<HTMLInputElement>
  value: string
  open: boolean
  active: number
  recent: string[]
  rows: ShopSearchRow[]
  loading: boolean
  failed: boolean
  empty: boolean
  onOpenChange: (open: boolean) => void
  onChange: (value: string) => void
  onSubmit: (value: string) => void
  onKeyDown: KeyboardEventHandler<HTMLInputElement>
  onClear: () => void
  onClearRecent: () => void
  onRemoveRecent: (term: string) => void
  onRetry: () => void
}

export function ShopSearch({
  className,
  inputRef,
  value,
  open,
  active,
  recent,
  rows,
  loading,
  failed,
  empty,
  onOpenChange,
  onChange,
  onSubmit,
  onKeyDown,
  onClear,
  onClearRecent,
  onRemoveRecent,
  onRetry
}: ShopSearchProps) {
  const listboxId = useId()
  const query = value.trim()
  const sections: [string, string][] = query
    ? [
        ['facets', t('search.explore')],
        ['items', t('search.items')],
        ['collections', t('search.collections')],
        ['creators', t('search.creators')]
      ]
    : [
        ['recent', t('search.recent')],
        ['popular', t('search.popular')]
      ]
  const option = (row: ShopSearchRow, i: number) => ({
    id: row.id,
    role: 'option' as const,
    'aria-selected': i === active,
    'data-active': i === active || undefined,
    'data-kind': row.kind,
    onClick: () => row.activate('click')
  })
  return (
    <div
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-testid="search"
      onBlur={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && onOpenChange(false)}
    >
      <form
        role="search"
        onSubmit={(e) => {
          e.preventDefault()
          onSubmit(value)
        }}
      >
        <SearchBar
          appearance="semiTransparent"
          viewport="responsive"
          inputRef={inputRef}
          role="combobox"
          label={t('search.label')}
          aria-expanded={open}
          aria-controls={listboxId}
          aria-autocomplete="list"
          aria-activedescendant={active >= 0 ? rows[active]?.id : undefined}
          placeholder={t('search.placeholder')}
          spellCheck={false}
          value={value}
          onValueChange={(next) => {
            onChange(next)
            onOpenChange(true)
          }}
          onFocus={() => onOpenChange(true)}
          onKeyDown={onKeyDown}
          onClear={onClear}
          clearLabel={t('search.clear')}
          leading={<GeneralSearch />}
          data-testid="search-input"
        />
      </form>
      {open ? (
        <div
          className={styles.panel}
          data-state={query ? 'results' : 'history'}
          data-testid="search-panel"
          onMouseDown={(e) => (e.target as HTMLElement).closest('button') || e.preventDefault()}
        >
          {loading ? (
            <p className={styles.empty} role="status">
              {t('search.searching')}
            </p>
          ) : null}
          {failed ? (
            <p className={styles.empty} role="alert">
              {t('search.error')}{' '}
              <button type="button" className={styles.link} onClick={onRetry}>
                {t('search.retry')}
              </button>
            </p>
          ) : null}
          {empty ? (
            <p className={styles.empty} role="status">
              {t('search.noEntities', { query })}
            </p>
          ) : null}
          {!query && recent.length > 0 ? (
            <div className={styles.historyHead}>
              <span>{t('search.recent')}</span>
              <button type="button" className={styles.link} onClick={onClearRecent}>
                {t('search.clearRecent')}
              </button>
            </div>
          ) : null}
          <div className={query ? styles.resultarea : styles.recentarea}>
            <div id={listboxId} role="listbox" aria-label={t('search.suggestions')} className={styles.listbox}>
              {/* The sections scroll; See all stays under them, in view. */}
              <div className={styles.scroll}>
              {sections.map(([section, heading]) => {
                const inSection = rows
                  .map((r, i) => [r, i] as const)
                  .filter(([r]) => r.section === section)
                if (inSection.length === 0) return null
                if (section === 'recent') {
                  return (
                    <div key={section} role="group" aria-label={heading}>
                      {inSection.map(([row, i]) => (
                        <div key={row.id} className={styles.recent} {...option(row, i)}>
                          <GeneralVisited
                            aria-hidden="true"
                            size={24}
                            className={styles.recenticon}
                          />
                          <span className={styles.recenttext}>{row.label}</span>
                        </div>
                      ))}
                    </div>
                  )
                }
                if (section === 'popular') {
                  return (
                    <div key={section} role="group" aria-label={heading}>
                      <div className={styles.historyHead} role="presentation">
                        <span>{heading}</span>
                      </div>
                      <div className={styles.chips} role="none">
                        {inSection.map(([row, i]) => (
                          <span key={row.id} className={styles.chip} {...option(row, i)}>
                            {row.label}
                          </span>
                        ))}
                      </div>
                    </div>
                  )
                }
                return (
                  <div key={section} role="group" aria-label={heading}>
                    <div className={styles.head} role="presentation">
                      <span>{heading}</span>
                    </div>
                    {inSection.map(([row, i]) =>
                      row.entry ? (
                        <div key={row.id} className={styles.entry} {...option(row, i)}>
                          {row.entry}
                        </div>
                      ) : (
                        <div key={row.id} className={styles.row} {...option(row, i)}>
                          {row.thumb}
                          <span className={styles.text}>
                            <span className={styles.name} title={row.title}>
                              {row.label}
                            </span>
                            {row.sub ? <span className={styles.sub}>{row.sub}</span> : null}
                          </span>
                        </div>
                      )
                    )}
                  </div>
                )
              })}
              </div>
              {rows.map((row, i) =>
                row.section === 'see-all' ? (
                  <div key={row.id} className={styles.seeall} {...option(row, i)}>
                    {row.label}
                  </div>
                ) : null
              )}
            </div>
            {/* The removals are controls, not options: beside the listbox, one per recent row, in the tab order. */}
            {!query && recent.length > 0 ? (
              <ul className={styles.removes} aria-label={t('search.recent')}>
                {recent.map((term) => (
                  <li key={term}>
                    <button
                      type="button"
                      className={styles.remove}
                      aria-label={t('search.removeRecent', { query: term })}
                      onClick={() => {
                        onRemoveRecent(term)
                      }}
                    >
                      <GeneralClose aria-hidden="true" size={20} />
                    </button>
                  </li>
                ))}
              </ul>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  )
}
