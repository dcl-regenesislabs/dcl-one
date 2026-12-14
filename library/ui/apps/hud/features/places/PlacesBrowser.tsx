// The Places browser: the 68px header band the menu pages share (title,
// section pills, Filter & Sort, search), a row of category chips, and a five-column grid of cards.
// The Featured chip shows the curated places in the feed's order: Filter & Sort is off while it is
// chosen, and it and the Recent pill, which is a sort, leave each other.
// Shared by the in-world PlacesPage and the post-jump-in PlacesPicker; the host supplies a
// pick action.

import { useEffect, useMemo, useRef, useState } from 'react'
import { CheckBold, ChevronDown, Heart, Pin, SearchField, Tabs } from '../../design'
import { PlaceCard } from './PlaceCard'
import { usePlaces, type PlacesSection, type PlacesSort } from './usePlaces'
import { isHiddenPlace, type DiscoverPlace } from '@explorer-core/features/places/placesApi'
import { placeAnalytics } from '@explorer-core/features/places/placesAnalytics'
import { track } from '@explorer-core/lib/analytics'
import { CAT_ICONS } from '../map/mapArt'
import { FEATURED_CATEGORY, PLACE_CATEGORIES } from './placeCategories'
import featuredIcon from '../../assets/map/icons/layer-poi.png'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import styles from './PlacesPage.module.css'
import { BrowseLoading, Button, EmptyState } from '@dcl/one-ui'

type Pill = 'explore' | 'recent' | 'favourites' | 'my'
const CARD_SECTION = { explore: 'browse', recent: 'recent', favourites: 'favorites', my: 'myplaces' } as const

export interface PlaceCardOrigin {
  source: 'explore' | 'lobby'
  from_section: (typeof CARD_SECTION)[Pill] | 'places_recent'
  is_startup: boolean
}

// Recent is the public feed, newest first: the HUD keeps no visit history.
const PILLS: { id: Pill; label: string; icon: React.JSX.Element; section: PlacesSection }[] = [
  { id: 'explore', label: 'Explore', icon: <CompassGlyph />, section: 'all' },
  { id: 'recent', label: 'Recent', icon: <RecentGlyph />, section: 'all' },
  { id: 'favourites', label: 'Favorites', icon: <HeartGlyph />, section: 'favourites' },
  { id: 'my', label: 'My Places', icon: <Pin size={20} />, section: 'my' }
]

const CATEGORIES = ['all', FEATURED_CATEGORY, ...PLACE_CATEGORIES.map((c) => c.id)]
const CHIP_ICONS: Record<string, string | undefined> = { ...CAT_ICONS, [FEATURED_CATEGORY]: featuredIcon }

const SORT_OPTIONS: { label: string; value: PlacesSort }[] = [
  { label: 'Most active', value: 'most_active' },
  { label: 'Most liked', value: 'like_score_best' },
  { label: 'Newest', value: 'created_at' },
  { label: 'Name', value: 'name' }
]

const SEARCH_DEBOUNCE_MS = 300

// An empty personal section, signed in or not. A guest is asked to sign in, in the words of decentraland.org/places.
const EMPTY_SECTION: Record<Exclude<PlacesSection, 'all'>, { title: string; subtitle: string; signedOut: string }> = {
  favourites: { title: 'No favourites yet', subtitle: "You haven't favourited any places yet.", signedOut: 'Sign in and favourite places to find them here.' },
  my: { title: 'No places of your own', subtitle: 'Places you own will show up here.', signedOut: 'Sign in to see the places you created.' }
}

function CompassGlyph(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="9" />
      <path d="M15.5 8.5l-2 5-5 2 2-5z" />
    </svg>
  )
}
function RecentGlyph(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3.5 12a8.5 8.5 0 1 0 2.6-6.1L3.5 8.4" />
      <path d="M3.5 4v4.4h4.4M12 7.5V12l3 2" />
    </svg>
  )
}
function HeartGlyph(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="2" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 20.5S3.5 15.4 3.5 9.2A4.7 4.7 0 0 1 12 6.6a4.7 4.7 0 0 1 8.5 2.6c0 6.2-8.5 11.3-8.5 11.3z" />
    </svg>
  )
}
function FilterGlyph(): React.JSX.Element {
  return (
    <svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
      <path d="M9 6h12M3 12h12M9 18h12" />
      <circle cx="6" cy="6" r="2.4" />
      <circle cx="18" cy="12" r="2.4" />
      <circle cx="6" cy="18" r="2.4" />
    </svg>
  )
}

export function PlacesBrowser({
  account,
  headExtra,
  columns,
  analyticsSource,
  isStartup = false,
  onTravel,
  onPick
}: {
  account?: string | null
  /** Slot rendered at the far right of the header (e.g. the picker's "Skip" button). */
  headExtra?: React.ReactNode
  /** The results grid's column count; unset, the page's five. */
  columns?: number
  analyticsSource?: PlaceCardOrigin['source']
  isStartup?: boolean
  onTravel?: (place: DiscoverPlace, origin?: PlaceCardOrigin) => boolean
  onPick: (place: DiscoverPlace, origin?: PlaceCardOrigin) => void
}): React.JSX.Element {
  const { places: list, total, loading, loadingMore, hasMore, loadMore, retry, error, signedOut, search, setSearch, category, setCategory, sort, setSort, section, setSection } = usePlaces(account, analyticsSource != null)
  // Local input value, debounced into the hook's `search` so we don't refetch on every keystroke.
  const [draft, setDraft] = useState(search)
  const [sortOpen, setSortOpen] = useState(false)
  const [pill, setPill] = useState<Pill>('explore')
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    if (timer.current) clearTimeout(timer.current)
    timer.current = setTimeout(() => setSearch(draft), SEARCH_DEBOUNCE_MS)
    return () => {
      if (timer.current) clearTimeout(timer.current)
    }
  }, [draft, setSearch])

  const applySearch = (value: string): void => {
    if (timer.current) clearTimeout(timer.current)
    setSearch(value)
  }

  // Escape closes the open sort list before the page
  useEffect(() => {
    if (sortOpen) return registerCancelLayer(() => setSortOpen(false))
  }, [sortOpen])

  const pick = (id: Pill): void => {
    const next = PILLS.find((p) => p.id === id)
    if (!next) return
    setPill(next.id)
    setSection(next.section)
    setSortOpen(false)
    if (next.id === 'recent') {
      setSort('created_at')
      if (category === FEATURED_CATEGORY) setCategory('all')
    } else if (next.id === 'explore' && sort === 'created_at') setSort('most_active')
  }

  const pickCategory = (id: string): void => {
    setCategory(id)
    if (id !== FEATURED_CATEGORY) return
    setSortOpen(false)
    if (pill === 'recent') {
      setPill('explore')
      setSort('most_active')
    }
  }
  // Sorting is for the public browse, and not for the curated set.
  const sortable = section === 'all' && category !== FEATURED_CATEGORY

  // A search or a personal section shows everything it returns: hiding is for the unfiltered browse only.
  const filtered = search.trim() !== '' || section !== 'all'
  const mainList = useMemo(() => (filtered ? list : list.filter((p) => !isHiddenPlace(p))), [list, filtered])
  // The lobby's visit rail and the full Places page keep their own Recent attribution.
  const fromSection = analyticsSource === 'lobby' && pill === 'recent' ? 'places_recent' : CARD_SECTION[pill]
  const origin: PlaceCardOrigin | undefined = analyticsSource && { source: analyticsSource, from_section: fromSection, is_startup: isStartup }
  const openPlace = (place: DiscoverPlace, index: number): void => {
    if (origin == null) {
      onPick(place)
      return
    }
    track('place_card_clicked', { ...placeAnalytics(place), ...origin, results_count: total, result_position: index + 1 })
    onPick(place, origin)
  }

  return (
    <div className={styles.browser}>
      <header className={styles.header}>
        <h1 className={styles.title}>Places</h1>
        <Tabs variant="section" className={styles.sectionTabs} items={PILLS} value={pill} onChange={pick} aria-label="Places sections" />
        <div className={styles.tools}>
          <div className={styles.sortWrap}>
            <button type="button" className={styles.sort} aria-haspopup="listbox" aria-expanded={sortOpen} disabled={!sortable} onClick={() => setSortOpen((o) => !o)}>
              <FilterGlyph />
              <span>Filter &amp; Sort</span>
              <ChevronDown size={14} />
            </button>
            {sortOpen && sortable && (
              <>
                <div className={styles.sortScrim} onClick={() => setSortOpen(false)} />
                <div className={styles.sortMenu} role="listbox" aria-label="Sort by">
                  <div className={styles.sortHead}>Sort by</div>
                  {SORT_OPTIONS.map((o) => (
                    <button
                      key={o.value}
                      type="button"
                      role="option"
                      aria-selected={o.value === sort}
                      className={styles.sortItem}
                      onClick={() => {
                        setSort(o.value)
                        setPill(o.value === 'created_at' ? 'recent' : 'explore')
                        setSortOpen(false)
                      }}
                    >
                      {o.label}
                      {o.value === sort && <CheckBold size={14} />}
                    </button>
                  ))}
                </div>
              </>
            )}
          </div>
          {/* Enter applies the box at once; the cancel key empties it, and the next one leaves it to the session, which blurs it. */}
          <SearchField variant="light" role="searchbox" label="Search places" placeholder="Search" value={draft} onChange={setDraft} onSubmit={applySearch} onClear={() => applySearch('')} clearOnCancel />
          {headExtra}
        </div>
      </header>

      <div className={styles.categories} role="group" aria-label="Categories">
        {CATEGORIES.map((c) => (
          <button key={c} type="button" aria-pressed={c === category} className={`${styles.category} ${c === category ? styles.categoryOn : ''}`.trim()} onClick={() => pickCategory(c)}>
            <img src={CHIP_ICONS[c] ?? CAT_ICONS.all} alt="" width={26} height={26} draggable={false} />
            {c}
          </button>
        ))}
      </div>

      {/* the search the hook runs is the trimmed box: the results answer the box once they match */}
      <div className={styles.results} role="region" aria-label="Places results" aria-busy={loading || draft.trim() !== search}>
        {loading ? (
          <BrowseLoading />
        ) : error && list.length === 0 ? (
          <EmptyState variant="inline" tone="error" title="Couldn't load places" subtitle={error} actions={[{ label: 'Retry', onClick: retry }]} />
        ) : mainList.length === 0 ? (
          <EmptyState
            variant="inline"
            icon={section === 'favourites' ? <Heart size={34} /> : <Pin size={34} />}
            title={section === 'all' ? 'No results' : EMPTY_SECTION[section].title}
            subtitle={section === 'all' ? 'Nothing matched your search.' : signedOut ? EMPTY_SECTION[section].signedOut : EMPTY_SECTION[section].subtitle}
          />
        ) : (
          <div className={styles.grid} style={columns != null ? { gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` } : undefined}>
            {mainList.map((place, index) => (
              <PlaceCard key={place.id} place={place} onClick={() => openPlace(place, index)} onTravel={onTravel && ((picked) => onTravel(picked, origin))} />
            ))}
          </div>
        )}
        {error && list.length > 0 && (
          <EmptyState variant="inline" tone="error" title="Couldn't load more places" subtitle={error} actions={[{ label: 'Retry', onClick: retry }]} />
        )}
        {!loading && !error && hasMore && (
          <Button appearance="hud" variant="secondary" className={styles.more} disabled={loadingMore} onClick={loadMore}>
            {loadingMore ? 'Loading more…' : 'Load more places'}
          </Button>
        )}
      </div>
    </div>
  )
}
