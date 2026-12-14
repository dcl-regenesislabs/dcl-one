import { useEffect, useRef, useState, type ReactNode } from 'react'
import { GeneralImage } from '../../foundations/icons/general'
import styles from './CardImage.module.css'
import { imageSource } from '../../link.helpers'
import { contentLabel, hasRenderableContent } from '../../content.helpers'

export type CardImageProps = {
  src?: string | null
  fallbackSrc?: string
  alt: string
  priority?: boolean
  fallback?: ReactNode
  /** How the image fills the box: `cover` (default) crops it, `contain` shows all of it. */
  fit?: 'cover' | 'contain'
  className?: string
}

function ImageAttempt({
  src,
  fallbackSrc,
  alt,
  priority = false,
  fallback,
  fit,
  className
}: CardImageProps) {
  const image = useRef<HTMLImageElement>(null)
  const [failed, setFailed] = useState<readonly string[]>([])
  const [loaded, setLoaded] = useState<string>()
  const candidates = [
    ...new Set(
      [src, fallbackSrc].filter(
        (value): value is string => typeof value === 'string' && !!value.trim()
      )
    )
  ]
  const actual = candidates.find((candidate) => !failed.includes(candidate))
  // Caller content stays exposed; only the default icon is decorative under a blank name.
  const callerFallback = hasRenderableContent(fallback) ? fallback : undefined
  const state = !candidates.length
    ? 'empty'
    : !actual
      ? 'failed'
      : loaded === actual
        ? 'ready'
        : 'loading'
  useEffect(() => {
    const element = image.current
    if (!actual || !element?.complete) return
    // A cached SSR image may finish before hydration attaches load/error handlers.
    if (element.naturalWidth > 0) setLoaded(actual)
    else setFailed((previous) => [...new Set([...previous, actual])])
  }, [actual])
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(' ')}
      data-state={state}
      data-fit={fit === 'contain' ? fit : undefined}
      role={!actual && alt ? 'img' : undefined}
      aria-label={!actual && alt ? alt : undefined}
      aria-hidden={!actual && !alt && callerFallback === undefined ? true : undefined}
    >
      {actual ? (
        <img
          key={actual}
          ref={image}
          className={styles.image}
          src={actual}
          alt={alt}
          loading={priority ? 'eager' : 'lazy'}
          fetchPriority={priority ? 'high' : undefined}
          decoding="async"
          onLoad={() => setLoaded(actual)}
          onError={() => setFailed((previous) => [...new Set([...previous, actual])])}
        />
      ) : (
        (callerFallback ?? <GeneralImage size={32} aria-hidden="true" />)
      )}
    </span>
  )
}

export function CardImage(props: CardImageProps) {
  const src = imageSource(props.src)
  const fallbackSrc = imageSource(props.fallbackSrc)
  // Isolate normalized source pairs so late old-image events cannot poison a replacement.
  return (
    <ImageAttempt
      key={JSON.stringify([src ?? null, fallbackSrc ?? null])}
      {...props}
      alt={contentLabel(props.alt, '')}
      src={src}
      fallbackSrc={fallbackSrc}
    />
  )
}
