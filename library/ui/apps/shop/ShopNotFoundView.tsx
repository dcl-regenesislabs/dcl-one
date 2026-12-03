import type { MouseEventHandler } from 'react'
import { t } from '../../../shop/discovery/intl'
import { Button } from '../../components/Button/Button'
import { EmptyState } from '../../components/EmptyState/EmptyState'
import cart from './assets/cart.svg'
import styles from './ShopNotFoundView.module.css'

export interface ShopNotFoundViewProps {
  href: string
  onLinkClick: MouseEventHandler<HTMLAnchorElement>
}

export function ShopNotFoundView({ href, onLinkClick }: ShopNotFoundViewProps) {
  return (
    <section className={styles.page}>
      <EmptyState
        data-testid="notfound"
        appearance="shop"
        className={styles.message}
        titleAs="h1"
        title={t('notFound.title')}
        subtitle={t('notFound.body')}
        icon={<img src={cart} alt="" width={44} height={44} />}
        actions={
          <Button href={href} variant="inverse" onClick={onLinkClick}>
            {t('notFound.cta')}
          </Button>
        }
      />
    </section>
  )
}
