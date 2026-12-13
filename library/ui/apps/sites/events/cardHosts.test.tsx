import { cleanup, render, screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { CommunityEventsList, type CommunityListMore } from '../social/CommunityLists'
import { AllEvents } from './AllEvents'
import { Upcoming } from './Upcoming'
import type { ExperienceCardProps, UpcomingEventCardProps } from './types'

afterEach(cleanup)

const event: ExperienceCardProps = {
  id: 'e1',
  title: 'Poker Night',
  image: 'https://example.test/cover.png',
  href: '/events?id=e1',
  live: false,
  time: { label: '8:00 PM', dateTime: '2026-11-20T20:00:00Z' }
}
const upcoming: UpcomingEventCardProps = {
  id: 'u1',
  title: 'Takeover Tuesday',
  image: 'https://example.test/cover.png',
  href: '/events?id=u1',
  time: { label: '6:00 PM' }
}
const DAY = { key: '2026-11-20', label: 'Today', fullLabel: 'Friday, November 20', isToday: true }
const more: CommunityListMore = {
  state: 'none',
  manual: false,
  sentinelRef: null,
  onLoadMore: () => {}
}

const calendar = (layout: 'list' | 'columns', cards: ExperienceCardProps[]) =>
  render(
    <AllEvents
      days={[{ ...DAY, cards }]}
      layout={layout}
      canGoBack={false}
      onPrevious={() => {}}
      onNext={() => {}}
    />
  )

describe('the small EventCard in its hosts', () => {
  describe('when the phone calendar lists a day', () => {
    it('should put the cover first on every card, live or not', () => {
      calendar('list', [event, { ...event, id: 'e2', live: true, users: 4 }])
      const cards = within(
        screen.getByRole('list', { name: 'Events for Friday, November 20' })
      ).getAllByRole('article')
      expect(cards).toHaveLength(2)
      for (const card of cards) expect(card).toHaveClass('small', 'coverStart')
    })
  })

  describe('when the calendar shows day columns', () => {
    it('should use day cards, none of them cover-first', () => {
      calendar('columns', [event])
      const card = screen.getByRole('article')
      expect(card).toHaveClass('day')
      expect(card).not.toHaveClass('coverStart')
    })
  })

  describe('when the Upcoming rail renders', () => {
    it('should use the responsive cover in the Sites rail', () => {
      render(<Upcoming cards={[upcoming]} />)
      const card = screen.getByRole('article')
      expect(card).toHaveClass('small', 'mobileCoverStart')
      expect(card).not.toHaveClass('coverStart')
    })
  })

  describe('when a community lists its upcoming events', () => {
    it('should keep the cover after the text', () => {
      render(
        <CommunityEventsList status="ready" cards={[upcoming]} onRetry={() => {}} more={more} />
      )
      const card = screen.getByRole('article')
      expect(card).toHaveClass('small')
      expect(card).not.toHaveClass('mobileCoverStart')
      expect(card).not.toHaveClass('coverStart')
    })
  })
})
