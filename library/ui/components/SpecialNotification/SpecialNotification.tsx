import { useCallback, useState, type ReactNode } from 'react'
import styles from './SpecialNotification.module.css'

export type SpecialNotificationProps = {
  title: ReactNode
  description?: ReactNode
  /** Decorative artwork supplied by the notification producer. */
  image?: string
  onOpen?: () => void
  openLabel?: string
}

export function SpecialNotification({
  title,
  description,
  image,
  onOpen,
  openLabel
}: SpecialNotificationProps) {
  const [loadedImage, setLoadedImage] = useState<string>()
  const markLoaded = useCallback((node: HTMLImageElement | null) => {
    if (node?.complete && node.naturalWidth > 0) setLoadedImage(image)
  }, [image])
  const content = (
    <>
      <span className={styles.frame} aria-hidden="true">
        <span className={styles.shine}>
          <span className={styles.glow} />
          <span className={styles.rays} />
          <span className={styles.sparkles} />
        </span>
        {image && (
          <img
            className={styles.image}
            src={image}
            alt=""
            ref={markLoaded}
            onLoad={() => setLoadedImage(image)}
            data-loaded={loadedImage === image || undefined}
          />
        )}
      </span>
      <span className={styles.copy}>
        <span className={styles.title}>{title}</span>
        {description && <span>{description}</span>}
      </span>
    </>
  )
  return onOpen ? (
    <button type="button" className={styles.toast} aria-label={openLabel} onClick={onOpen}>
      {content}
    </button>
  ) : (
    <div className={styles.toast}>{content}</div>
  )
}
