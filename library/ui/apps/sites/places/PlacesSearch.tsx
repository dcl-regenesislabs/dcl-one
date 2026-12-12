import { useState } from 'react'
import { Panel } from '../../../components/Panel/Panel'
import { ResultsBlogEntry } from '../../../components/ResultsBlogEntry/ResultsBlogEntry'
import { useSearchOptions } from '../../../components/SearchBar/useSearchOptions'
import { SearchBar } from '../../../components/SearchBar/SearchBar'
import { GeneralSearch } from '../../../foundations/icons'
import type { ExploreBandProps } from './ExploreBand'
import styles from './ExploreBand.module.css'

export function PlacesSearch({
  search,
  onSearch,
  labels,
  suggestions
}: Pick<ExploreBandProps, 'search' | 'onSearch' | 'labels' | 'suggestions'>) {
  const [showSuggestions, setShowSuggestions] = useState(false)
  const results = suggestions?.places ?? []
  const options = useSearchOptions(results.length)
  const expanded = showSuggestions && results.length > 0
  const closeSuggestions = () => {
    setShowSuggestions(false)
    options.reset()
  }
  return (
    <div
      className={styles.search}
      onBlur={(event) => {
        const target = event.relatedTarget
        if (!event.currentTarget.contains(target) || target?.matches('button')) closeSuggestions()
      }}
    >
      <SearchBar
        appearance="semiTransparent"
        viewport="responsive"
        role={suggestions ? 'combobox' : 'searchbox'}
        aria-autocomplete={suggestions ? 'list' : undefined}
        aria-expanded={suggestions ? expanded : undefined}
        aria-controls={expanded ? options.listId : undefined}
        aria-activedescendant={expanded ? options.activeId : undefined}
        label={labels.search}
        placeholder={labels.searchPlaceholder}
        clearLabel={labels.clearSearch}
        value={search}
        onFocus={() => setShowSuggestions(true)}
        onClick={() => setShowSuggestions(true)}
        onValueChange={(value) => {
          options.reset()
          setShowSuggestions(true)
          onSearch(value)
        }}
        onKeyDown={(event) => {
          if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return
          options.onKeyDown(
            event,
            expanded,
            Boolean(results.length),
            () => setShowSuggestions(true),
            closeSuggestions
          )
        }}
        onClear={() => {
          closeSuggestions()
          onSearch('')
        }}
        clearOnEscape
        leading={<GeneralSearch />}
      />
      {expanded && (
        <Panel
          className={styles.suggestions}
          id={options.listId}
          role="listbox"
          aria-label={labels.search}
        >
          {results.map((card, index) => (
            <a
              href={card.href}
              id={`${options.listId}-${index}`}
              role="option"
              tabIndex={-1}
              aria-selected={options.active === index}
              key={card.id}
              className={styles.suggestion}
              onMouseDown={(event) => {
                if (event.button === 0) event.preventDefault()
              }}
              onClick={(event) => {
                suggestions?.onOpen(card, event)
                closeSuggestions()
              }}
            >
              <ResultsBlogEntry
                product="web"
                title={card.title}
                image={card.image ?? undefined}
                summary={card.coords}
                term={search.trim()}
                active={options.active === index}
              />
            </a>
          ))}
        </Panel>
      )}
    </div>
  )
}
