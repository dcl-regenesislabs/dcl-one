// The in-world Shop's search box on the catalogue (All, Wearables, Emotes): the field, and under it, while the field has
// the focus and some text, its suggestions (ui/ShopSearchSuggestions, DS searchbar-white). The field still searches the
// grid as it is typed into (InWorldShop's debounce), so the suggestions only add shortcuts: an item opens its panel, a
// collection searches by its name, and See all or Enter close them over the results the grid already shows.
//
// An ARIA combobox: the focus stays in the field, whose own keydown moves the active option with the arrows and picks
// it with Enter (a focused text field may take its keys; the engine resolves no actions while one holds focus). The
// cancel key, matched as the HUD binds it (isCancelKey), closes the open panel and stops there: the field keeps its focus
// and the session's own handler, which would blur the field, never sees that press. With the panel closed, the next
// press is the session's as for any field. While the field holds focus every session action is inert, a gamepad Cancel
// included (useEngineSession), so nothing under the panel closes behind it either. The panel is also a cancel layer, as
// the Shop's filters and cart are, for any Cancel that reaches the session with it open. Typing opens it again.

import { useEffect, useId, useState } from 'react'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import { SearchField } from '@hud/design'
import { isCancelKey } from '@hud/lib/bindingLabels'
import { shortAddr } from '@explorer-core/lib/identity'
import { highlightMatches } from '@shop/discovery/lib/highlight'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import { listingKey } from './listingKey'
import { useCollectionCovers, useSearchSuggestions } from './searchSuggestions'
import { ShopSearchSuggestions, suggestionOptionIds, type ShopSuggestion } from './ui'

/** How long the typing settles before the suggestions are read. */
const SUGGEST_DEBOUNCE_MS = 200

export function InWorldSearch({
  value,
  onChange,
  placeholder,
  onPickItem,
  resultsCount,
  className
}: {
  value: string
  onChange: (value: string) => void
  placeholder: string
  /** An item picked in the suggestions, as the suggestion has it (the host reads its running sale). */
  onPickItem: (item: CatalogItem) => void
  /** How many results the grid shows for the current text, under its section and filters, once it has them: See all's
   *  number. Null while unknown (See all then has none): the suggestions' own total counts every category. */
  resultsCount: number | null
  className?: string
}): React.JSX.Element {
  const listbox = useId()
  const [open, setOpen] = useState(false)
  const [active, setActive] = useState(-1)
  const query = value.trim()
  const [settled, setSettled] = useState(query)
  useEffect(() => {
    const t = setTimeout(() => setSettled(query), SUGGEST_DEBOUNCE_MS)
    return () => clearTimeout(t)
  }, [query])
  const shown = open && query !== ''
  const suggestions = useSearchSuggestions(settled, shown)
  // An answer for an earlier text (kept while the next is read) is shown, but can't be picked.
  const data = suggestions.data
  const stale = suggestions.isPlaceholderData || settled !== query
  const covers = useCollectionCovers(shown ? (data?.collections.map((c) => c.contractAddress) ?? []) : [])
  // The open panel is a cancel layer: the session's Cancel closes it first.
  useEffect(() => (shown ? registerCancelLayer(() => setOpen(false)) : undefined), [shown])
  // A new answer, or a new text, starts with no option active.
  useEffect(() => setActive(-1), [data, settled, shown])

  const label = (name: string): React.ReactNode =>
    highlightMatches(name, settled).map((seg, i) => (seg.match ? <strong key={i}>{seg.text}</strong> : <span key={i}>{seg.text}</span>))
  const by = (address: string, name: string | null): string | undefined => (address || name ? `By ${name || shortAddr(address)}` : undefined)

  const items: ShopSuggestion[] = (data?.items ?? []).map((item) => ({
    // An item is its id on its network: the twins on Ethereum and Polygon are two rows.
    id: listingKey(item),
    label: label(item.name),
    title: item.name,
    sub: by(item.creator, item.creatorName),
    thumbnail: item.thumbnail,
    rarity: item.rarity ?? undefined,
    onPick: () => {
      setOpen(false)
      onPickItem(item)
    }
  }))
  const collections: ShopSuggestion[] = (data?.collections ?? []).map((collection, i) => ({
    // An address can name a collection on each network: the row's place keeps the twins apart.
    id: `${i}:${collection.contractAddress}`,
    label: label(collection.name),
    title: collection.name,
    sub: by(collection.creator, collection.creatorName),
    thumbnail: covers[i]?.thumbnail,
    rarity: covers[i]?.rarity ?? undefined,
    onPick: () => {
      setOpen(false)
      onChange(collection.name)
    }
  }))
  const total = (data?.total ?? 0) === 0 ? 0 : resultsCount
  const options = suggestionOptionIds(listbox, items, collections, total)
  const seeAll = (): void => setOpen(false)
  const pick = (index: number): void => {
    if (index < items.length) items[index]!.onPick()
    else if (index < items.length + collections.length) collections[index - items.length]!.onPick()
    else seeAll()
  }

  // The field's keys, while its panel shows: the arrows move the active option (none can be active on stale rows),
  // Enter picks it, or with none active closes the panel over the grid's results.
  const onKeyDownCapture = (e: React.KeyboardEvent): void => {
    if (!(e.target instanceof HTMLInputElement) || !shown || e.nativeEvent.isComposing) return
    if (isCancelKey(e.nativeEvent)) {
      e.preventDefault()
      e.stopPropagation()
      setOpen(false)
      return
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      if (stale || options.length === 0) return
      setActive((at) => (e.key === 'ArrowDown' ? Math.min(at + 1, options.length - 1) : Math.max(at - 1, -1)))
    } else if (e.key === 'Enter') {
      if (active >= 0 && !stale) {
        e.preventDefault()
        pick(active)
      } else setOpen(false)
    }
  }

  return (
    <div
      className={className}
      onFocus={() => setOpen(true)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOpen(false)
      }}
      onKeyDownCapture={onKeyDownCapture}
    >
      <SearchField
        variant="light"
        value={value}
        onChange={(next) => {
          onChange(next)
          setOpen(true)
        }}
        placeholder={placeholder}
        combobox={{ controls: listbox, expanded: shown, activeDescendant: shown && active >= 0 && !stale ? options[active] : undefined }}
      />
      {shown && (
        <ShopSearchSuggestions
          id={listbox}
          query={settled}
          items={items}
          collections={collections}
          total={total}
          active={stale ? -1 : active}
          loading={suggestions.isFetching}
          stale={stale}
          failed={suggestions.isError}
          onSeeAll={seeAll}
          onRetry={() => void suggestions.refetch()}
        />
      )}
    </div>
  )
}
