import { useId, type ReactNode } from 'react'
import { JumpInCTA } from '../../../components/JumpInCTA/JumpInCTA'
import { Button } from '../../../components/Button/Button'
import { CopyFeedback } from '../../../components/CopyFeedback/CopyFeedback'
import { EventCard, EventCardAction } from '../../../components/EventCard/EventCard'
import { GeneralCopy } from '../../../foundations/icons'
import { Carousel, type CarouselLabels } from '../shared/Carousel'
import styles from './WhatsOn.module.css'

type WhatsOnCardData = {
  id: string
  title: string
  image: string | null
  /** The event or place page; the whole card follows it. */
  href: string
  users?: number
  /** Names the user count for assistive technology, e.g. "12 online". */
  usersLabel?: string
  /** The in-world position the hover call jumps to. */
  jumpHref?: string
  started?: { dateTime: string; label: string }
  /** Public attendees, shown as faces beside the count. */
  attendees?: readonly { id: string; name: string; avatarUrl: string }[]
  share?: boolean
  /** The host; `href` links the name to their profile. */
  creator?: { name: string; href?: string }
}

type WhatsOnProps = {
  title: string
  cards: readonly WhatsOnCardData[]
  labels: {
    live: string
    by: string
    jumpIn: string
    activity?: {
      attendees: string
      copyLink: (title: string) => string
      copied: string
      copyFailed: string
    }
  }
  /** The phone carousel's controls. */
  carouselLabels: CarouselLabels
  viewAll: { label: string; href: string; onClick?: () => void }
  /** Decorative background supplied by the owning route. */
  background?: ReactNode
  /** Called when a card's page link is followed, e.g. for analytics. */
  onCardClick?: (card: WhatsOnCardData) => void
  /** Called when a card's jump-in call is followed, e.g. for analytics. */
  onJumpInClick?: (card: WhatsOnCardData) => void
}

// Source draws the View All chevron with @mui/icons-material's ChevronRight; the same path keeps the pixels.
function Icon({ d, name }: { d: string; name: string }) {
  return (
    <svg
      viewBox="0 0 24 24"
      focusable="false"
      aria-hidden="true"
      // The page-parity tool (tooling/shop-parity) finds the icon by this id, the one the reference's icon has.
      data-testid={`${name}Icon`}
    >
      <path d={d} fill="currentColor" />
    </svg>
  )
}
const CHEVRON = 'M10 6 8.59 7.41 13.17 12l-4.58 4.59L10 18l6-6z'

// decentraland.org turns the What's On carousel every 5 s, the interval its home page sets for this section.
const AUTOPLAY_MS = 5000

/** The design's live event card (EventCard `day`, live): cover with LIVE, count and attendees, title,
    "by <creator>", the start and, on hover, JUMP IN and the copy-link action. */
function Card({
  card,
  labels,
  as: Root = 'li',
  onClick,
  onJumpInClick
}: {
  card: WhatsOnCardData
  labels: WhatsOnProps['labels']
  as?: 'li' | 'div'
  onClick?: () => void
  onJumpInClick?: () => void
}) {
  const activity = labels.activity
  const shareHref =
    card.share && activity
      ? typeof window === 'undefined'
        ? card.href
        : new URL(card.href, window.location.href).href
      : undefined
  const actions =
    card.jumpHref || shareHref ? (
      <>
        {card.jumpHref ? (
          <JumpInCTA size="lg" href={card.jumpHref} label={labels.jumpIn} onClick={onJumpInClick} />
        ) : null}
        {shareHref && activity ? (
          <CopyFeedback
            value={shareHref}
            copiedLabel={activity.copied}
            errorAnnouncement={activity.copyFailed}
          >
            {(copy) => (
              <EventCardAction
                aria-label={activity.copyLink(card.title)}
                onClick={copy}
                // It only copies, so it shows the copy mark, not Share's.
                icon={<GeneralCopy size={24} aria-hidden="true" />}
              />
            )}
          </CopyFeedback>
        ) : null}
      </>
    ) : undefined
  return (
    <Root className={styles.card} data-card={card.title}>
      <EventCard
        variant="day"
        live
        liveLabel={labels.live}
        title={card.title}
        href={card.href}
        onOpen={onClick}
        image={card.image}
        players={card.users}
        playersLabel={card.usersLabel}
        attendees={
          activity && card.attendees
            ? { label: activity.attendees, people: card.attendees }
            : undefined
        }
        byLabel={labels.by}
        creator={
          card.creator ? { name: card.creator.name, profileHref: card.creator.href } : undefined
        }
        time={card.started && activity ? card.started : undefined}
        actions={actions}
      />
    </Root>
  )
}

/** "What's on": up to three live places and events, a row on desktop and source's carousel below
    991px; both render and the viewport width picks one, so SSR markup is stable. */
function WhatsOn({
  title,
  cards,
  labels,
  carouselLabels,
  viewAll,
  background,
  onCardClick,
  onJumpInClick
}: WhatsOnProps) {
  const titleId = useId()
  if (!cards.length) return null
  const click = (card: WhatsOnCardData) => onCardClick && (() => onCardClick(card))
  const jumpIn = (card: WhatsOnCardData) => onJumpInClick && (() => onJumpInClick(card))
  return (
    <section className={styles.root} aria-labelledby={titleId}>
      {background ? (
        <div className={styles.background} aria-hidden="true" inert>
          {background}
        </div>
      ) : null}
      <h2 id={titleId} className={styles.title}>
        {title}
      </h2>
      <ul className={styles.grid}>
        {cards.map((card) => (
          <Card
            key={card.id}
            card={card}
            labels={labels}
            onClick={click(card)}
            onJumpInClick={jumpIn(card)}
          />
        ))}
      </ul>
      <Carousel
        className={styles.carousel}
        items={cards}
        autoplayDelay={AUTOPLAY_MS}
        getKey={(card) => card.id}
        labelledBy={titleId}
        labels={carouselLabels}
        renderSlide={(card) => (
          <Card
            card={card}
            labels={labels}
            as="div"
            onClick={click(card)}
            onJumpInClick={jumpIn(card)}
          />
        )}
      />
      <Button
        variant="outline"
        size="md"
        href={viewAll.href}
        onClick={viewAll.onClick}
        trailingIcon={<Icon d={CHEVRON} name="ChevronRight" />}
      >
        {viewAll.label}
      </Button>
    </section>
  )
}

export { WhatsOn }
export type { WhatsOnCardData, WhatsOnProps }
