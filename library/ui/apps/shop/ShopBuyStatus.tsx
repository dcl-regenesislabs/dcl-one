// from: marketplace@3bf3662f:webapp/src/components/Routes/Routes.tsx (the buy/status routes) and the
//       BuyPage/StatusPage it renders (+ StatusPage.css, images/buy-nfts-status-page-stars-*.svg); v2 ui3/src/marketplace/pages/MkBuyStatusPage.tsx (moved here: its copy and
//       states). Marketplace UI: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.
import type { ComponentType, ReactNode } from 'react'
import { Spinner } from '../../components/Spinner/Spinner'
import styles from './ShopBuyStatus.module.css'

export type ShopBuyStatusState = 'pending' | 'complete' | 'failed' | 'cancelled' | 'unknown'

const COPY: Record<ShopBuyStatusState, { title: string; body: string }> = {
  pending: {
    title: 'Your item is on its way!',
    body: 'The transaction can take up to 3 minutes to be processed.'
  },
  complete: { title: 'All done!', body: 'You can find your item in' },
  failed: {
    title: 'Something went wrong',
    body: 'The purchase could not be completed and nothing was delivered. Credits it reserved come back to your balance. You can try again from'
  },
  cancelled: {
    title: 'Purchase cancelled',
    body: 'This purchase was cancelled before it went out. You can try again from'
  },
  unknown: { title: '', body: '' }
}

type ShopBuyStatusProps = {
  status: ShopBuyStatusState
  loading: boolean
  txUrl: string | null
  thumbnail?: string | null
  myItemsHref: string
  itemHref: string
  browseHref: string
  Link: ComponentType<{ to: string; children: ReactNode; className?: string }>
}

export function ShopBuyStatus({
  status,
  loading,
  txUrl,
  thumbnail,
  myItemsHref,
  itemHref,
  browseHref,
  Link
}: ShopBuyStatusProps) {
  const copy = COPY[status]
  return (
    <main className={styles.root} aria-labelledby="shop-buystatus-title">
      <section
        className={styles.card}
        data-status={status}
        data-testid="buy-status"
        role={status === 'failed' ? 'alert' : 'status'}
      >
        <div className={styles.img} aria-hidden="true">
          <div className={styles.frame}>{thumbnail ? <img src={thumbnail} alt="" /> : null}</div>
        </div>
        <h1 id="shop-buystatus-title" className={styles.title}>
          {loading ? 'Checking your purchase…' : copy.title}
        </h1>
        {status === 'pending' || loading ? (
          <div className={styles.status} role="status">
            <Spinner variant="light" size={20} aria-hidden />
            <p>Processing Transaction</p>
          </div>
        ) : null}
        {!loading ? (
          <p className={styles.desc}>
            {status === 'complete' ? (
              <>
                {copy.body} <Link to={myItemsHref}>My Items</Link>.
              </>
            ) : status === 'failed' || status === 'cancelled' ? (
              <>
                {copy.body} <Link to={itemHref}>the item's page</Link>.
              </>
            ) : (
              copy.body
            )}
          </p>
        ) : null}
        {txUrl ? (
          <a className={styles.tx} href={txUrl} target="_blank" rel="noopener noreferrer">
            View transaction
          </a>
        ) : null}
        {status === 'complete' ? (
          <Link className={styles.cta} to={browseHref}>
            Explore more collectibles
          </Link>
        ) : null}
      </section>
    </main>
  )
}
