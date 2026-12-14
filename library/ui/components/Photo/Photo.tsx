import { useEffect, useRef, useState, type CSSProperties, type MouseEventHandler } from 'react'
import { GeneralImage, GeneralLock, GeneralMenu } from '../../foundations/icons'
import { Skeleton } from '../Skeleton/Skeleton'
import styles from './Photo.module.css'

export type PhotoProps = {
  /** Omit while the photo itself is pending. */
  src?: string
  label: string
  loading?: 'eager' | 'lazy'
  privateLabel?: string
  className?: string
  style?: CSSProperties
  /**
   * `hud` (not in Figma) is the Explorer HUD's tile: the photo fills its frame, and pointer hover, keyboard focus or
   * an open menu draw a 4px orange outline over its edge and show a narrow options trigger.
   */
  appearance?: 'default' | 'hud'
  /** Viewer activation stays with the host. */
  onOpen?: () => void
  /** Disable viewer activation until the image has loaded. */
  waitForImage?: boolean
  menu?: {
    label: string
    expanded?: boolean
    onClick: MouseEventHandler<HTMLButtonElement>
  }
}

/** A photo thumbnail with an optional photo viewer and a separate options trigger. */
export function Photo({ src, ...props }: PhotoProps) {
  return <PhotoContent key={src} src={src} {...props} />
}

function PhotoContent({
  src,
  label,
  loading,
  privateLabel,
  className,
  style,
  appearance = 'default',
  onOpen,
  waitForImage,
  menu
}: PhotoProps) {
  const imageRef = useRef<HTMLImageElement>(null)
  const [status, setStatus] = useState<'loading' | 'ready' | 'error'>('loading')
  const accessibleName = privateLabel ? `${label}, ${privateLabel}` : label
  const ready = status === 'ready'
  const hud = appearance === 'hud'

  useEffect(() => {
    const image = imageRef.current
    // A photo can load or fail before the hydrated image sees the event.
    if (src && image?.complete) setStatus(image.naturalWidth > 0 ? 'ready' : 'error')
  }, [src])

  const image = (
    <>
      {status === 'loading' && <Skeleton tone={hud ? 'band' : 'brand'} className={styles.skeleton} />}
      {status === 'error' ? (
        <span className={styles.fallback} aria-hidden="true">
          <GeneralImage size={40} />
        </span>
      ) : src ? (
        <img
          ref={imageRef}
          className={styles.image}
          src={src}
          alt=""
          loading={loading}
          draggable={false}
          onLoad={() => setStatus('ready')}
          onError={() => setStatus('error')}
        />
      ) : null}
    </>
  )

  return (
    <div
      className={[styles.root, ready && styles.ready, menu?.expanded && styles.menuOpen, className]
        .filter(Boolean)
        .join(' ')}
      style={style}
      data-appearance={hud ? 'hud' : undefined}
      aria-busy={status === 'loading'}
    >
      <div className={styles.media}>
        {onOpen ? (
          <button
            type="button"
            className={styles.open}
            aria-label={accessibleName}
            disabled={!src || (waitForImage && !ready)}
            onClick={onOpen}
          >
            {image}
          </button>
        ) : (
          <div role="img" aria-label={accessibleName} className={styles.open}>
            {image}
          </div>
        )}
        {privateLabel && (
          <span className={styles.privateBadge} aria-hidden="true">
            <GeneralLock size={16} />
          </span>
        )}
        {ready && menu && (
          <button
            type="button"
            className={styles.menu}
            aria-label={menu.label}
            aria-haspopup="menu"
            aria-expanded={menu.expanded ?? false}
            onClick={menu.onClick}
          >
            {hud ? (
              <svg className={styles.dots} viewBox="0 0 13 48" aria-hidden="true" focusable="false">
                <circle cx="6.5" cy="5.5" r="5.5" />
                <circle cx="6.5" cy="24" r="5.5" />
                <circle cx="6.5" cy="42.5" r="5.5" />
              </svg>
            ) : (
              <GeneralMenu size={22} aria-hidden="true" />
            )}
          </button>
        )}
      </div>
    </div>
  )
}
