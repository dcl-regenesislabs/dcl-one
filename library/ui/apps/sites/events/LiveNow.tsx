import { useId, useState } from 'react'
import { PagedRail } from '../../../components/PagedRail/PagedRail'
import { Skeleton } from '../../../components/Skeleton/Skeleton'
import { GeneralLive } from '../../../foundations/icons'
import { DayCard } from './cards'
import type { LiveEventCardProps, LivePlaceCardProps } from './types'
import { useEventsCopy } from './locale'
import styles from './LiveNow.module.css'

/**
 * Currently running events. When none qualifies, the `fallback` place (Genesis Plaza) takes the rail
 * alone; with neither, the section is hidden.
 */
function LiveNow({
  cards,
  fallback,
  loading = false
}: {
  cards: readonly LiveEventCardProps[]
  fallback?: LivePlaceCardProps
  loading?: boolean
}) {
  const { text } = useEventsCopy()
  const titleId = useId()
  // A successful server read already has its final geometry. Only an unresolved first read needs a reservation.
  const [reserveSpace] = useState(loading)
  const slides = cards.length
    ? cards.map((card, index) => (
        <div key={card.id} className={styles.slide}>
          <DayCard {...card} live priority={index === 0} />
        </div>
      ))
    : fallback && (
        <div className={styles.slide}>
          <DayCard {...fallback} live={false} placeFallback priority />
        </div>
      )
  if (!slides && !loading) return null
  return (
    <section className={styles.root} aria-labelledby={titleId} aria-busy={loading}>
      <h2 id={titleId} className={styles.title}>
        <GeneralLive size={28} aria-hidden="true" className={styles.icon} />
        {text('Live Now')}
      </h2>
      <div className={reserveSpace ? styles.reserved : undefined}>
        {loading ? (
          <div className={styles.placeholder} aria-hidden="true">
            <Skeleton className={styles.cover} />
            <div className={styles.details}>
              <Skeleton tone="neutral" className={styles.name} />
              <Skeleton tone="neutral" className={styles.host} />
            </div>
          </div>
        ) : (
          /* Room in the clip for the cards' hover lift and glow: 24px above, 16px at each side and below. */
          <PagedRail
            pagination="dots"
            perPage="fit"
            gap={16}
            bleed={16}
            bleedTop={24}
            bleedEnd={16}
            keepPage
            className={styles.rail}
            previousLabel={text('Show previous live events')}
            nextLabel={text('Show next live events')}
            dotsLabel={text('{section} pages', { section: text('Live Now') })}
            pageLabel={(page, pages) => text('Page {page} of {pages}', { page, pages })}
          >
            {slides}
          </PagedRail>
        )}
      </div>
    </section>
  )
}

export { LiveNow }
