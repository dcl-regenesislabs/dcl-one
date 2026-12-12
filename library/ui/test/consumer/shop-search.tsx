// The foundations first: their layer statement then orders dcl.foundations before dcl.components, as in an app.
import '../../foundations/foundations.css'
import { useState } from 'react'
import { createRoot } from 'react-dom/client'
import { ResultsAssetEntry, ShopSearch, type ShopSearchRow } from '@dcl/one-ui'

// ?state= picks one of Figma searchbar-semi-transparent's open states: results (results-shop), history or not-found
// (the default). Images are https so CardImage draws them; the test never loads them.
const params = new URLSearchParams(location.search)
const state = params.get('state') ?? 'not-found'
// ?keys moves the active row with the arrow keys, as the host does, and adds one row of each other kind: a facet
// and a creator to the results, popular searches to the history.
const keys = params.has('keys')
const noop = () => {}
const runs = (name: string) =>
  name
    .split(/(Shark)/)
    .filter(Boolean)
    .map((text) => ({ text, match: text === 'Shark' }))
const entry = (
  id: string,
  kind: 'item' | 'collection',
  name: string,
  creator: string
): ShopSearchRow => ({
  id,
  kind,
  section: kind === 'item' ? 'items' : 'collections',
  label: name,
  entry: (
    <ResultsAssetEntry
      product="semiTransparent"
      name={name}
      match={runs(name)}
      creator={`By ${creator}`}
      image={`https://peer.example/${id}.png`}
      rarity="legendary"
    />
  ),
  activate: noop
})
const results: ShopSearchRow[] = [
  entry('item-0', 'item', 'Shark Backpack', 'OHDE'),
  entry('item-1', 'item', 'Shark Suit', 'Eyethentic'),
  entry('item-2', 'item', 'BlockBite Shark', 'Rizk'),
  entry('item-3', 'item', 'Lil Shark Earrings', 'bumbo'),
  entry('item-4', 'item', 'Great White Shark Skin', 'MrMookie'),
  entry('col-0', 'collection', 'BlockBite Shark', 'Rizk'),
  entry('col-1', 'collection', 'Roustan Sparkle Shark Head', 'Roustan'),
  entry('col-2', 'collection', 'RZF Shark Suit', 'RZF'),
  {
    id: 'see-all',
    kind: 'see-all',
    section: 'see-all',
    label: 'See all 18 results',
    activate: noop
  }
]
const recent = ['Volcano', 'Genesis City', 'Wondermine']
const history: ShopSearchRow[] = recent.map((term) => ({
  id: `recent-${term}`,
  kind: 'recent',
  section: 'recent',
  label: term,
  activate: noop
}))

const thumb = <span style={{ display: 'block', width: 40, height: 40 }} />
const facet: ShopSearchRow = {
  id: 'facet-0',
  kind: 'facet',
  section: 'facets',
  label: 'Shark in Wearables',
  thumb,
  activate: noop
}
const creator: ShopSearchRow = {
  id: 'creator-0',
  kind: 'creator',
  section: 'creators',
  label: 'SharkDesigns',
  sub: '12 items',
  thumb,
  activate: noop
}
const popular: ShopSearchRow[] = ['Wings', 'Halo'].map((term) => ({
  id: `popular-${term}`,
  kind: 'popular',
  section: 'popular',
  label: term,
  activate: noop
}))
// In the host's order, which is the panel's: facets, items, collections, creators, See all.
const pick = (id: string) => results.filter((row) => row.id === id)
const keyResults = [facet, ...pick('item-0'), ...pick('col-0'), creator, ...pick('see-all')]
const rows = keys
  ? state === 'results'
    ? keyResults
    : [...history, ...popular]
  : state === 'results'
    ? results
    : state === 'history'
      ? history
      : []

function Fixture() {
  const [active, setActive] = useState(keys ? -1 : state === 'history' ? 1 : -1)
  return (
    <ShopSearch
      inputRef={null}
      value={state === 'history' ? '' : state === 'results' ? 'shark' : 'hat'}
      open
      active={active}
      recent={state === 'history' ? recent : []}
      rows={rows}
      loading={false}
      failed={false}
      empty={state === 'not-found'}
      onOpenChange={noop}
      onChange={noop}
      onSubmit={noop}
      onKeyDown={(event) => {
        if (!keys || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp')) return
        event.preventDefault()
        const step = event.key === 'ArrowDown' ? 1 : -1
        setActive((current) => Math.min(rows.length - 1, Math.max(0, current + step)))
      }}
      onClear={noop}
      onClearRecent={noop}
      onRemoveRecent={noop}
      onRetry={noop}
    />
  )
}

createRoot(document.getElementById('root')!).render(<Fixture />)
