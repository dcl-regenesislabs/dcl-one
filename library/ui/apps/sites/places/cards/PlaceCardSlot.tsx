import { useEffect, useRef, useState } from 'react'
import { PlaceCard } from '../../../../components/PlaceCard/PlaceCard'
import dclLogo from '../../assets/dcl-logo.svg'
import type { PlaceCardSlotProps } from './types'

function PlaceCardSlot(props: PlaceCardSlotProps) {
  const item = useRef<HTMLLIElement>(null)
  const [reached, setReached] = useState(false)
  const hasActions = !props.skeleton && Boolean(props.renderActions)
  useEffect(() => {
    if (
      reached ||
      !hasActions ||
      !item.current ||
      typeof IntersectionObserver === 'undefined' ||
      !window.matchMedia?.('(hover: none)').matches
    )
      return
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setReached(true)
    })
    observer.observe(item.current)
    return () => observer.disconnect()
  }, [hasActions, reached])

  if (props.skeleton) {
    return (
      <li className={props.listItemClassName} aria-hidden="true">
        <PlaceCard loading={props.skeleton} />
      </li>
    )
  }

  const { card, labels, onOpen, onJumpIn } = props
  const creator = card.creator
  return (
    <li
      ref={item}
      className={props.listItemClassName}
      onPointerEnter={() => setReached(true)}
      onFocusCapture={() => setReached(true)}
      onTouchStart={() => setReached(true)}
    >
      <PlaceCard
        title={card.title}
        titleHeading="h3"
        href={card.href}
        jumpHref={card.jumpHref}
        jumpLabel={labels.jumpIn}
        jumpAccessibleLabel={`${labels.jumpIn}: ${card.title}`}
        onOpen={onOpen && ((event) => onOpen(card, event))}
        onJumpIn={onJumpIn && ((event) => onJumpIn(card, event))}
        image={card.image ?? undefined}
        players={card.users}
        playersLabel={card.usersLabel}
        live={card.live}
        liveEventName={card.liveEventName}
        liveLabel={labels.live}
        featured={card.featured}
        featuredLabel={labels.featured}
        coords={card.coords}
        byLabel={labels.by}
        rating={card.rating}
        actions={props.renderActions?.(card, reached)}
        creator={
          creator && {
            name: creator.name,
            profileHref: creator.href,
            avatar: creator.foundation ? dclLogo : creator.avatarUrl,
            avatarBackground: creator.avatarBackground,
            fallbackInitial: true
          }
        }
      />
    </li>
  )
}

export { PlaceCardSlot }
export type { PlaceCardSlotProps }
