import { useEffect, useId, useState } from 'react'
import { JumpInCTA } from '../../../components/JumpInCTA/JumpInCTA'
import glow from '../assets/ellipse_gradient.webp'
import { Carousel, type CarouselLabels } from '../shared/Carousel'
import { WIDE } from './Hero'
import {
  VideoCard,
  type VideoCardItem as VibeItem,
  type VideoCardLabels as VibeLabels
} from '../../../components/VideoCard/VideoCard'
import avatarFace from '../assets/avatar_face.webp'
import styles from './CatchTheVibe.module.css'

type CatchTheVibeProps = {
  title: string
  items: readonly VibeItem[]
  /** Accessible names; play and pause name the clip, e.g. "Play: AlanHowick". */
  labels: VibeLabels
  /** The phone and tablet carousel's controls. */
  carouselLabels: CarouselLabels
  /** The "Hang out now" call under the clips: a link into the world. */
  hangOut?: { label: string; href: string; onClick?: () => void }
}

function CatchTheVibe({ title, items, labels, carouselLabels, hangOut }: CatchTheVibeProps) {
  const titleId = useId()
  const [layout, setLayout] = useState<'wide' | 'narrow' | null>(null)
  useEffect(() => {
    const media = window.matchMedia(WIDE)
    const update = () => setLayout(media.matches ? 'wide' : 'narrow')
    update()
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [])
  return (
    <section className={styles.root} aria-labelledby={titleId}>
      <img className={styles.glow} src={glow} alt="" loading="lazy" />
      <h2 id={titleId} className={styles.title}>
        {title}
      </h2>
      <ul className={styles.cards}>
        {items.map((item) => (
          <VideoCard
            key={item.id}
            item={item}
            labels={labels}
            enabled={layout === 'wide'}
            fallbackAvatar={avatarFace}
          />
        ))}
      </ul>
      {/* Below 991px (source's useDesktopMediaQuery) the clips are source's carousel instead of a row. */}
      <Carousel
        className={styles.carousel}
        items={items}
        getKey={(item) => item.id}
        labelledBy={titleId}
        labels={carouselLabels}
        pagination="dots"
        renderSlide={(item, peek) => (
          <VideoCard
            key={item.id}
            item={item}
            labels={labels}
            as="div"
            enabled={layout === 'narrow' && !peek}
            fallbackAvatar={avatarFace}
            hoverPreview={false}
          />
        )}
      />
      {hangOut ? (
        <JumpInCTA
          className={styles.hangOut}
          href={hangOut.href}
          label={hangOut.label}
          onClick={hangOut.onClick}
        />
      ) : null}
    </section>
  )
}

export { CatchTheVibe }
export type { CatchTheVibeProps, VibeItem }
