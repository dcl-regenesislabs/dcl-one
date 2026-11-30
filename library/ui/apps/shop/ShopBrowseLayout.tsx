// from: shop@94584a5c:app/src/pages/Assets.styles.ts, app/src/styles/browseLayout.styles.ts (the sidebar + main
//       grid and its mobile bottom-sheet drawer, closed on Escape or the scrim, body scroll locked while open)

import { useEffect, type ReactNode } from 'react'

import { t } from '../../../shop/discovery/intl'
import { useMediaQuery } from '../../hooks/useMediaQuery'
import { Modal } from '../../components/Modal/Modal'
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
  const mobile = useMediaQuery('(max-width: 900px)')
  useEffect(() => {
    if (!open) return
    const desktop = window.matchMedia?.('(min-width: 901px)')
    const closeOnDesktop = (event: MediaQueryListEvent) => {
      if (event.matches) onClose()
    }
    desktop?.addEventListener('change', closeOnDesktop)
    return () => desktop?.removeEventListener('change', closeOnDesktop)
  }, [open, onClose])

  return (
    <div data-shop-browse="root" className={styles.root} data-testid={testId}>
      <div data-shop-browse="sidebar-column" className={styles.col}>
        {sidebarTop}
        {mobile || open ? (
          <Modal
            layout="sheet"
            open={open}
            title={t('assets.filters')}
            closeLabel={t('assets.closeFilters')}
            onClose={onClose}
            data-open={open || undefined}
            data-testid="browse-sidebar"
            actions={
              <Button className={styles.showItems} onClick={onClose}>
                {t('assets.showItems')}
              </Button>
            }
          >
            {sidebar}
          </Modal>
        ) : (
          <aside
            className={styles.sidebar}
            data-testid="browse-sidebar"
            aria-label={t('assets.filters')}
          >
            {sidebar}
          </aside>
        )}
      </div>
      <div data-shop-browse="main" className={styles.main}>
        {children}
      </div>
    </div>
  )
}
