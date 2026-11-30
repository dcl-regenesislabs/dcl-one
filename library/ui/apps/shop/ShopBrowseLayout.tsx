// from: shop@94584a5c:app/src/pages/Assets.styles.ts, app/src/styles/browseLayout.styles.ts (the sidebar + main
//       grid and its mobile bottom-sheet drawer, closed on Escape or the scrim, body scroll locked while open)

import { useEffect, type ReactNode } from 'react'

import { t } from '../../../shop/discovery/intl'
import { CloseButton } from '../../components/CloseButton/CloseButton'
import { Button } from '../../components/Button/Button'
import styles from './ShopBrowseLayout.module.css'

export function ShopBrowseLayout({
  sidebar,
  sidebarTop,
  children,
  open,
  onClose,
  testId = 'browse'
}: {
  sidebar: ReactNode
  sidebarTop?: ReactNode
  children: ReactNode
  open: boolean
  onClose: () => void
  testId?: string
}) {
  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose()
    }
    document.addEventListener('keydown', onKey)
    const prev = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    return () => {
      document.removeEventListener('keydown', onKey)
      document.body.style.overflow = prev
    }
  }, [open, onClose])

  return (
    <div data-shop-browse="root" className={styles.root} data-testid={testId}>
      {open ? <div className={styles.scrim} onClick={onClose} aria-hidden /> : null}
      <div data-shop-browse="sidebar-column" className={styles.col}>
        {sidebarTop}
        <aside
          className={styles.sidebar}
          data-open={open || undefined}
          data-testid="browse-sidebar"
          aria-label={t('assets.filters')}
        >
          <div className={styles.drawerhead}>
            <h2>{t('assets.filters')}</h2>
            <CloseButton variant="plain" onClick={onClose} aria-label={t('assets.closeFilters')} />
          </div>
          <div className={styles.scroll}>{sidebar}</div>
          <div className={styles.drawerfoot}>
            <Button onClick={onClose}>{t('assets.showItems')}</Button>
          </div>
        </aside>
      </div>
      <div data-shop-browse="main" className={styles.main}>
        {children}
      </div>
    </div>
  )
}
