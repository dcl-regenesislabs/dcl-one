import { useId } from 'react'
import { EventCard } from '../../../components/EventCard/EventCard'
import { Carousel, type CarouselLabels } from '../shared/Carousel'
import styles from './WeeklyRituals.module.css'

type RitualCard = {
  id: string
  /** The card's text is baked into its image, so the title is the image's alternative text. */
  title: string
  href: string
  image: string
}

type WeeklyRitualsProps = {
  title: string
  cards: readonly RitualCard[]
  labels: CarouselLabels
  /** Called when a ritual's link is followed, e.g. for analytics. */
  onCardClick?: (card: RitualCard) => void
}

// decentraland.org turns this carousel every 4 s: its carousel's own default interval.
const AUTOPLAY_MS = 4000

/**
 * "Your Weekly Rituals": the recurring events as the design's web event cards in a carousel, with
 * only the current card interactive.
 */
function WeeklyRituals({ title, cards, labels, onCardClick }: WeeklyRitualsProps) {
  const titleId = useId()
  return (
    <section className={styles.root} aria-labelledby={titleId}>
      <div className={styles.inner}>
        <h2 id={titleId} className={styles.title}>
          {title}
        </h2>
        <Carousel
          className={styles.carousel}
          items={cards}
          autoplayDelay={AUTOPLAY_MS}
          getKey={(card) => card.id}
          labelledBy={titleId}
          labels={labels}
          pagination="dots"
          renderSlide={(card) => (
            // The design's web event card; the Carousel keeps the peeks inert.
            <div className={styles.card}>
              <EventCard
                variant="web"
                title={card.title}
                href={card.href}
                image={card.image}
                onOpen={() => onCardClick?.(card)}
              />
            </div>
          )}
        />
      </div>
    </section>
  )
}

export { WeeklyRituals }
export type { RitualCard, WeeklyRitualsProps }
