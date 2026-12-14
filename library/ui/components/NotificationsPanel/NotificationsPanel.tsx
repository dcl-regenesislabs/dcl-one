import { useRef, type ReactNode } from 'react'
import { ScrollThumb } from '../ScrollThumb/ScrollThumb'
import styles from './NotificationsPanel.module.css'

export type NotificationsPanelProps = {
  product: 'web' | 'explorer'
  title: string
  titleId?: string
  actions?: ReactNode
  children: ReactNode
}

/** The panel content. The app owns its dialog or anchor, status, and notification actions. */
export function NotificationsPanel({
  product,
  title,
  titleId,
  actions,
  children
}: NotificationsPanelProps) {
  const scroller = useRef<HTMLDivElement>(null)
  return (
    <div className={styles.panel} data-product={product}>
      <header className={styles.header}>
        <h2 id={titleId} className={styles.title}>{title}</h2>
        {actions}
      </header>
      <div className={styles.body}>
        <div ref={scroller} className={styles.content} role="region" aria-label={title} tabIndex={0}>
          {children}
        </div>
        <ScrollThumb target={scroller} tone={product === 'web' ? 'web' : 'outline'} className={styles.thumb} />
      </div>
    </div>
  )
}
