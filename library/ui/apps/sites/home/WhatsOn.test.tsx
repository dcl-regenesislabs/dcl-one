import { renderToStaticMarkup } from 'react-dom/server'
import { beforeEach, describe, expect, it } from 'vitest'
import { GeneralCopy, MenusShare } from '../../../foundations/icons'
import { WhatsOn, type WhatsOnProps } from './WhatsOn'

const page = (image: string) =>
  renderToStaticMarkup(
    <WhatsOn
      title="What's On"
      cards={[{ id: 'ev', title: 'Party', image, href: '/whats-on?id=ev' }]}
      labels={{ live: 'Live', by: 'by', jumpIn: 'Jump In' }}
      carouselLabels={{
        previous: 'Previous',
        next: 'Next',
        goTo: (n) => `Go to ${n}`,
        position: (n, total) => `${n} of ${total}`
      }}
      viewAll={{ label: 'View All', href: '/whats-on' }}
    />
  )

describe('WhatsOn', () => {
  it('should draw each card as the live event card with its cover', () => {
    const html = page('/content/contents/bafy1')
    expect(html).toContain('class="card day isLive"')
    expect(html).toContain('src="/content/contents/bafy1"')
  })

  it('should keep an image address with a quote inside the src attribute', () => {
    const html = page('https://example.org/a.png"); color: red; x: url("')
    expect(html).not.toContain('background-image')
    expect(html).toContain('src="https://example.org/a.png%22);%20color:%20red;%20x:%20url(%22"')
  })
})

describe('when the live event has a start and public attendees', () => {
  let props: WhatsOnProps

  beforeEach(() => {
    props = {
      title: "What's On",
      cards: [
        {
          id: 'ev',
          title: 'Party',
          image: null,
          href: '/events?id=ev',
          users: 1,
          usersLabel: '1 online',
          share: true,
          started: { dateTime: '2026-11-27T10:00:00.000Z', label: 'Started 5 min ago' },
          attendees: [{ id: 'ada', name: 'Ada', avatarUrl: '/profile-images/entities/face.png' }]
        }
      ],
      labels: {
        live: 'Live',
        by: 'by',
        jumpIn: 'Jump In',
        activity: {
          attendees: 'Event attendees',
          copyLink: (title) => `Copy event link: ${title}`,
          copied: 'Copied',
          copyFailed: 'Could not copy'
        }
      },
      carouselLabels: {
        previous: 'Previous',
        next: 'Next',
        goTo: (n) => `Go to ${n}`,
        position: (n, total) => `${n} of ${total}`
      },
      viewAll: { label: 'View All', href: '/events' }
    }
  })

  it('should expose the start, RSVP profile picture and copy-link action', () => {
    const html = renderToStaticMarkup(<WhatsOn {...props} />)
    expect(html).toContain('dateTime="2026-11-27T10:00:00.000Z">Started 5 min ago')
    expect(html).toContain('src="/profile-images/entities/face.png"')
    expect(html).toContain('aria-label="Event attendees"')
    expect(html).toContain('aria-label="Copy event link: Party"')
  })

  it('should draw the copy mark on the copy-link action, not the share mark', () => {
    const html = renderToStaticMarkup(<WhatsOn {...props} />)
    expect(html).toContain(renderToStaticMarkup(<GeneralCopy size={24} aria-hidden="true" />))
    expect(html).not.toContain(renderToStaticMarkup(<MenusShare size={24} aria-hidden="true" />))
  })

  describe('and the consumer has not supplied activity labels', () => {
    beforeEach(() => {
      delete props.labels.activity
    })

    it('should omit the optional activity content', () => {
      const html = renderToStaticMarkup(<WhatsOn {...props} />)
      expect(html).not.toContain('Started 5 min ago')
      expect(html).not.toContain('face.png')
      expect(html).not.toContain('Copy event link')
    })
  })
})
