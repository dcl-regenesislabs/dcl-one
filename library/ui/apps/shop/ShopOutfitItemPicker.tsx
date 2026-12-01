import type { ReactNode } from 'react'

import { Button } from '../../components/Button/Button'
import { Chip } from '../../components/Chip/Chip'
import { SearchBar } from '../../components/SearchBar/SearchBar'
import { ShopCard, ShopCardSkeleton } from '../../components/ShopCard/ShopCard'
import { GeneralSearch } from '../../foundations/icons/general'
import styles from './ShopOutfitItemPicker.module.css'

type Category = 'wearable' | 'emote'
type Choice = {
  key: string
  name: string
  image?: string
  price: ReactNode
  selected: boolean
  disabled: boolean
  onSelect: () => void
}

export function ShopOutfitItemPicker({
  category,
  onCategory,
  query,
  onQuery,
  choices,
  loading,
  error,
  hasMore,
  loadingMore,
  onMore
}: {
  category: Category
  onCategory: (category: Category) => void
  query: string
  onQuery: (query: string) => void
  choices: readonly Choice[]
  loading: boolean
  error?: string
  hasMore: boolean
  loadingMore: boolean
  onMore: () => void
}) {
  const searchLabel = category === 'emote' ? 'Search emotes…' : 'Search wearables…'
  return (
    <div className={styles.root} data-testid="outfit-picker">
      <div
        className={styles.categories}
        role="group"
        aria-label="What to browse"
        data-testid="outfit-picker-category"
      >
        {(['wearable', 'emote'] as const).map((key) => (
          <Chip
            key={key}
            label={key === 'wearable' ? 'Wearables' : 'Emotes'}
            variant="dark"
            selected={category === key}
            onClick={() => onCategory(key)}
          />
        ))}
      </div>
      <SearchBar
        label={searchLabel}
        placeholder={searchLabel}
        value={query}
        onValueChange={onQuery}
        leading={<GeneralSearch size={16} />}
        data-testid="outfit-picker-search"
      />
      {error ? (
        <p role="alert">{error}</p>
      ) : loading ? (
        <div className={styles.grid} aria-busy="true">
          {Array.from({ length: 8 }, (_, i) => (
            <ShopCardSkeleton key={i} variant="catalogue" />
          ))}
        </div>
      ) : choices.length === 0 ? (
        <p>No results</p>
      ) : (
        <div className={styles.grid}>
          {choices.map((choice) => (
            <ShopCard
              key={choice.key}
              variant="catalogue"
              name={choice.name}
              price={choice.price}
              image={choice.image}
              selected={choice.selected}
              selectDisabled={choice.disabled}
              onSelect={choice.onSelect}
              selectTestId="outfit-picker-item"
            />
          ))}
        </div>
      )}
      {hasMore && (
        <Button variant="outline" size="sm" onClick={onMore} disabled={loadingMore}>
          Load more
        </Button>
      )}
    </div>
  )
}
