import { cleanup, render } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { Upcoming } from './Upcoming'

afterEach(cleanup)

describe('Upcoming', () => {
  describe('when it shows events', () => {
    it('should give its small cards the Remind Me surface', () => {
      const { container } = render(
        <Upcoming
          cards={[
            {
              id: 'e1',
              title: 'Poker Night',
              image: null,
              href: '/events?id=e1',
              time: { label: 'Tomorrow 8:00 PM' }
            }
          ]}
        />
      )
      const article = container.querySelector('article')
      expect(article?.classList.contains('small')).toBe(true)
      expect(article?.classList.contains('reminderSurface')).toBe(true)
    })
  })
})
