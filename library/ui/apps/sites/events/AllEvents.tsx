import {
  useId,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent,
  type ReactNode,
  type Ref
} from 'react'
import { GeneralLeftArrow, GeneralRightArrow } from '../../../foundations/icons'
import { Tabs } from '../../../components/Tabs/Tabs'
import { TabsBar } from '../../../components/TabsBar/TabsBar'
import { Button } from '../../../components/Button/Button'
import { ScrollThumb } from '../../../components/ScrollThumb/ScrollThumb'
import { useArrowFocusHandoff } from '../../../hooks/useArrowFocusHandoff'
import { pressedWith } from '../../../components/ContextMenu/pressedWith'
import { Busy } from './Busy'
import { DayCard, UpcomingCard } from './cards'
import { MyEvents, type MyEventsProps } from './MyEvents'
import type { ExperienceCardProps } from './types'
import { useEventsCopy } from './locale'
import { Notice } from './Notice'
import styles from './AllEvents.module.css'

type AllEventsDay = {
  /** Stable per day, e.g. its ISO date. */
  key: string
  /** "Today", "Tomorrow", "Fri, Nov 13". */
  label: string
  /** The full date for assistive technology. */
  fullLabel: string
  isToday: boolean
  cards: readonly ExperienceCardProps[]
}

type AllEventsTab = 'all' | 'my'

/** Which way the last arrow paged, so the new days slide in from that side. */
type PageDirection = 'previous' | 'next'

type AllEventsProps = {
  sectionRef?: Ref<HTMLElement>
  /** The section's id, so the page can scroll to it. */
  id?: string
  days: readonly AllEventsDay[]
  /** One column per day from tablet up; one list on phones, as source. */
  layout: 'columns' | 'list' | 'responsive'
  canGoBack: boolean
  /** False at the last day the page offers. */
  canGoForward?: boolean
  onPrevious: () => void
  onNext: () => void
  /** All Events and My Events, for signed-in members only, as source; omitted, the section shows its title. */
  views?: {
    active: AllEventsTab
    hrefs: Record<AllEventsTab, string>
    /** Runs before a link is followed, so the page can navigate in place. */
    onFollow?: (view: AllEventsTab, event: MouseEvent<HTMLAnchorElement>) => void
  }
  /** What My Events shows while it is the active view. */
  mine?: MyEventsProps
  status?: 'ready' | 'loading' | 'unavailable'
  onRetry?: () => void
  /** Filters beside the title or the views, such as the date range the host owns. */
  controls?: ReactNode
}

const VIEWS = [
  { id: 'all', label: 'All Events' },
  { id: 'my', label: 'My Events' }
] as const

/**
 * All Events and My Events, source's pill tabs. Each is a link to its URL (so it works without script
 * and can be shared); the page swaps the panel in place.
 */
function Views({
  active,
  hrefs,
  onFollow,
  panelId
}: NonNullable<AllEventsProps['views']> & { panelId: string }) {
  const { text } = useEventsCopy()
  return (
    <TabsBar label={text('Events views')} variant="pill" className={styles.tabs}>
      {VIEWS.map((view) => (
        <Tabs
          key={view.id}
          variant="pill"
          label={text(view.label)}
          href={hrefs[view.id]}
          selected={view.id === active}
          aria-controls={panelId}
          onClick={onFollow && ((event: MouseEvent<HTMLAnchorElement>) => onFollow(view.id, event))}
        />
      ))}
    </TabsBar>
  )
}

function DayColumn({ day }: { day: AllEventsDay }) {
  const { text } = useEventsCopy()
  const scroller = useRef<HTMLUListElement>(null)
  return (
    <div className={styles.dayColumn}>
      <ul
        ref={scroller}
        className={styles.column}
        aria-label={text('Events for {day}', { day: day.fullLabel })}
        tabIndex={0}
      >
        {day.cards.length ? (
          day.cards.map((card) => (
            <li key={card.id}>
              <DayCard {...card} />
            </li>
          ))
        ) : (
          <li className={styles.empty}>{text('No events this day.')}</li>
        )}
        <li className={styles.filler} aria-hidden="true" />
      </ul>
      <ScrollThumb target={scroller} tone="web" className={styles.columnThumb} />
    </div>
  )
}

function DayList({
  days,
  direction
}: {
  days: readonly AllEventsDay[]
  direction?: PageDirection
}) {
  const { text } = useEventsCopy()
  const cards = days.flatMap((day) => day.cards)
  if (!cards.length) return <p className={styles.message}>{text('No events this day.')}</p>
  return (
    <ul
      className={styles.list}
      data-direction={direction}
      aria-label={days[0] && text('Events for {day}', { day: days[0].fullLabel })}
    >
      {cards.map((card) => (
        <li key={card.id}>
          <UpcomingCard {...card} coverPosition="start" reminderSurface />
        </li>
      ))}
    </ul>
  )
}

/** Every event, day by day, with previous and next days. */
function AllEvents({
  days,
  layout,
  canGoBack,
  canGoForward = true,
  onPrevious,
  onNext,
  views,
  mine,
  status = 'ready',
  onRetry,
  id,
  sectionRef,
  controls
}: AllEventsProps) {
  const { text } = useEventsCopy()
  const titleId = useId()
  const panelId = useId()
  const [direction, setDirection] = useState<PageDirection>()
  // An arrow is disabled at its end of the days; if it had the keyboard focus, the focus moves to the other one.
  const previousArrow = useRef<HTMLButtonElement>(null)
  const nextArrow = useRef<HTMLButtonElement>(null)
  // Keyed on the first day alone: a press moves it, while a resize that changes the columns (and so the count of days
  // or which arrow can move) does not, so it neither uses up a press's note nor moves the focus with no press.
  const noteArrowFocus = useArrowFocusHandoff(previousArrow, nextArrow, days[0]?.key)
  const panel = views ? { role: 'tabpanel', id: panelId } : {}
  return (
    <section
      id={id}
      ref={sectionRef}
      className={styles.root}
      data-layout={layout}
      aria-labelledby={views ? undefined : titleId}
      aria-label={views ? text('All Events') : undefined}
    >
      <div className={styles.header}>
        {views ? (
          <Views {...views} panelId={panelId} />
        ) : (
          <h2 id={titleId} className={styles.title}>
            {text('All Events')}
          </h2>
        )}
        {controls ? <div className={styles.controls}>{controls}</div> : null}
      </div>
      {views?.active === 'my' && mine ? (
        <div {...panel} aria-label={text('My Events')}>
          <MyEvents {...mine} />
        </div>
      ) : (
        <div
          {...panel}
          aria-label={views ? text('All Events') : undefined}
          className={styles.panel}
        >
          <nav className={styles.dates} aria-label={text('Event days')}>
            <Button
              variant="text"
              size="sm"
              iconOnly
              aria-label={text('Navigate to previous dates')}
              ref={previousArrow}
              disabled={!canGoBack}
              onClick={(event) => {
                noteArrowFocus(pressedWith(event) === 'keyboard')
                setDirection('previous')
                onPrevious()
              }}
            >
              <GeneralLeftArrow className={styles.dateIcon} size={20} aria-hidden="true" />
            </Button>
            <ol className={styles.dateLabels} data-direction={direction}>
              {days.map((day) => (
                <li
                  key={day.key}
                  className={styles.dateLabel}
                  aria-current={day.isToday ? 'date' : undefined}
                >
                  <span aria-hidden="true">{day.label}</span>
                  <span className={styles.visuallyHidden}>{day.fullLabel}</span>
                </li>
              ))}
            </ol>
            <Button
              variant="text"
              size="sm"
              iconOnly
              aria-label={text('Navigate to next dates')}
              ref={nextArrow}
              disabled={!canGoForward}
              onClick={(event) => {
                noteArrowFocus(pressedWith(event) === 'keyboard')
                setDirection('next')
                onNext()
              }}
            >
              <GeneralRightArrow className={styles.dateIcon} size={20} aria-hidden="true" />
            </Button>
          </nav>
          {status === 'unavailable' ? (
            <div className={styles.message}>
              <Notice tone="error">
                {text('Events are temporarily unavailable.')}{' '}
                {onRetry ? (
                  <Button variant="tertiary" size="md" onClick={onRetry}>
                    {text('Retry')}
                  </Button>
                ) : null}
              </Notice>
            </div>
          ) : status === 'loading' ? (
            <Busy layout="page">{text('Loading events…')}</Busy>
          ) : (
            <>
              {layout !== 'columns' && (
                <div className={layout === 'responsive' ? styles.narrowList : undefined}>
                  <DayList
                    days={layout === 'responsive' ? days.slice(0, 1) : days}
                    direction={direction}
                  />
                </div>
              )}
              {layout !== 'list' && (
                <div
                  className={styles.columns}
                  data-direction={direction}
                  style={{ '--columns': days.length } as CSSProperties}
                >
                  {days.map((day) => (
                    <DayColumn key={day.key} day={day} />
                  ))}
                </div>
              )}
            </>
          )}
        </div>
      )}
    </section>
  )
}

export { AllEvents }
export type { AllEventsDay, AllEventsProps, AllEventsTab }
