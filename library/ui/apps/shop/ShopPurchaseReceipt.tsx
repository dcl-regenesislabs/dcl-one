// from: shop@2d3bf62:app/src/pages/Success.tsx (+ Success.styles.ts, components/Confetti); marketplace@3bf3662f:webapp/src/components/SuccessPage/SuccessPage.tsx
//       (item, token and NAME successes). Marketplace UI: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.
//       Supersedes v2 ui3/src/marketplace/pages/MkSuccessPage.tsx.
import type { ComponentType, ReactNode } from 'react'
import { Button } from '../../components/Button/Button'
import { Spinner } from '../../components/Spinner/Spinner'
import { formatCredits } from '../../../shop/checkout/lib/currency'
import { ShopConfetti, ShopJumpInIcon } from './ShopCelebration'
import { ShopCreditMark } from './ShopCreditMark'
import styles from './ShopPurchaseReceipt.module.css'

const CheckMark = () => (
  <svg viewBox="0 0 18 18" width="12" height="12" aria-hidden="true">
    <path
      d="M4 9l3.5 3.5L14 5"
      fill="none"
      stroke="var(--dcl-neutrals-white)"
      strokeWidth="2.4"
      strokeLinecap="round"
      strokeLinejoin="round"
    />
  </svg>
)

function Receipts({ links, confirmed }: { links: readonly string[]; confirmed?: boolean }) {
  if (links.length === 0) return null
  return (
    <div className={styles.links} data-receipt={confirmed ? '' : undefined}>
      {links.map((url, i) => (
        <a
          key={url}
          className={styles.receipt}
          href={url}
          target="_blank"
          rel="noopener noreferrer"
        >
          {links.length > 1 ? `Receipt ${i + 1} of ${links.length} ↗` : 'View receipt ↗'}
        </a>
      ))}
    </div>
  )
}

function itemCount(n: number): string {
  return `${n} ${n === 1 ? 'item' : 'items'}`
}

export type ShopPurchaseReceiptProps = {
  settlement: 'pending' | 'indexing' | 'confirmed' | 'failed' | 'timed-out'
  items: readonly {
    name: string
    href?: string
    thumbnail?: string
    quantity: number
    method: 'credits' | 'mana'
    credits?: number
    creator?: string
  }[]
  creditsAdded?: number
  receiptLinks: readonly string[]
  iap: boolean
  onDone: () => void
  launchHref: string
  Link: ComponentType<{ to: string; children: ReactNode; className?: string }>
  CreatorBadge: ComponentType<{ address: string; prefix?: boolean; textOnly?: boolean }>
}

export function ShopPurchaseReceipt({
  settlement,
  items,
  creditsAdded,
  receiptLinks,
  iap,
  onDone,
  launchHref,
  Link,
  CreatorBadge
}: ShopPurchaseReceiptProps) {
  const subject = items.length === 1 ? <strong>{items[0]!.name}</strong> : itemCount(items.length)

  if (settlement !== 'confirmed') {
    return (
      <main className={styles.root} aria-labelledby="shop-success-title">
        {settlement === 'pending' || settlement === 'indexing' ? (
          <section
            className={styles.status}
            role="status"
            aria-live="polite"
            data-testid={settlement === 'indexing' ? 'success-indexing' : 'success-pending'}
          >
            <Spinner variant="light" size={40} aria-hidden />
            <h1 id="shop-success-title" className={styles.title}>
              {settlement === 'indexing'
                ? 'Finalizing your purchase…'
                : 'Processing your purchase…'}
            </h1>
            <p className={styles.sub}>
              {settlement === 'indexing' ? (
                <>Payment confirmed — adding {subject} to your wardrobe. Almost there.</>
              ) : (
                <>Confirming {subject} — this usually takes a few seconds. Keep this tab open.</>
              )}
            </p>
            <Receipts links={receiptLinks} />
          </section>
        ) : settlement === 'timed-out' ? (
          <section className={styles.status} role="status" data-testid="success-timed-out">
            <h1 id="shop-success-title" className={styles.title}>
              Still processing…
            </h1>
            <p className={styles.sub}>
              This is taking longer than usual to confirm. Your purchase may still complete — check{' '}
              <Link to="/shop/activity">Activity</Link> in a few minutes to see the final status. No
              need to buy again.
            </p>
            <Receipts links={receiptLinks} />
            <div className={styles.actions}>
              <Link className={styles.btn} data-variant="purple" to="/shop/activity">
                View your activity
              </Link>
              <Link className={styles.btn} data-variant="ghost" to="/shop/items">
                Keep shopping
              </Link>
            </div>
          </section>
        ) : (
          <section className={styles.status} role="alert" data-testid="success-failed">
            <h1 id="shop-success-title" className={styles.title}>
              Your purchase didn’t go through
            </h1>
            <p className={styles.sub}>
              The purchase couldn’t be completed, so nothing was delivered. Your Credits weren’t
              spent (any hold is released shortly) — you can try again.
            </p>
            <Receipts links={receiptLinks} />
            <div className={styles.actions}>
              <Link className={styles.btn} data-variant="purple" to="/shop/items">
                Back to shop
              </Link>
            </div>
          </section>
        )}
      </main>
    )
  }

  return (
    <main className={styles.root} aria-labelledby="shop-success-title">
      <ShopConfetti className={styles.confetti} />
      <section className={styles.done} data-testid="success-done">
        <div className={styles.banner} role="status">
          <span className={styles.bannerCheck} aria-hidden="true">
            <svg viewBox="0 0 60 60" width="60" height="60">
              <circle cx="30" cy="30" r="30" fill="var(--dcl-feedback-success)" />
              <path
                d="M18 31l8 8 16-18"
                fill="none"
                stroke="var(--dcl-neutrals-white)"
                strokeWidth="4.5"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </span>
          <p className={styles.bannerText}>
            <b id="shop-success-title">Your purchase was successful!</b>{' '}
            {iap
              ? 'You can find your items in your backpack.'
              : 'You can find your item in the My Items tab.'}
          </p>
        </div>

        <ul className={styles.list}>
          {creditsAdded ? (
            <li className={styles.credits} data-testid="success-credits">
              <span className={styles.check} aria-hidden="true">
                <CheckMark />
              </span>
              <ShopCreditMark size={30} />
              <p className={styles.creditsText}>
                <span className={styles.creditsAmount}>
                  {creditsAdded.toLocaleString('en-US')} Credits
                </span>{' '}
                <span>added</span>
              </p>
            </li>
          ) : null}
          {items.map((item, i) => (
            <li key={`${item.name}-${i}`} className={styles.item}>
              {i > 0 ? <span className={styles.divider} aria-hidden="true" /> : null}
              <div className={styles.row}>
                <span className={styles.thumb} data-thumb aria-hidden="true">
                  {item.thumbnail ? <img src={item.thumbnail} alt="" /> : null}
                  <span className={styles.check}>
                    <CheckMark />
                  </span>
                </span>
                <div className={styles.info} data-info>
                  <div className={styles.name} title={item.name}>
                    {item.href ? <Link to={item.href}>{item.name}</Link> : item.name}
                    {item.quantity > 1 ? (
                      <span className={styles.qty}> × {item.quantity}</span>
                    ) : null}
                  </div>
                  {item.creator ? (
                    <span className={styles.creator}>
                      <CreatorBadge address={item.creator} prefix textOnly />
                    </span>
                  ) : null}
                </div>
                <div className={styles.paid} data-price data-method={item.method}>
                  {item.method === 'credits' ? <ShopCreditMark size={22} /> : null}
                  {item.method === 'credits' && typeof item.credits === 'number' ? (
                    <span className={styles.amount} aria-label={`${item.credits} Credits`}>
                      {formatCredits(item.credits)}
                    </span>
                  ) : (
                    <span>
                      {item.method === 'credits' ? 'Paid with Credits' : 'Paid with MANA'}
                    </span>
                  )}
                </div>
              </div>
            </li>
          ))}
        </ul>

        <Receipts links={receiptLinks} confirmed />

        <div className={styles.ctas}>
          {iap ? (
            <>
              <Button variant="inverse" className={styles.cta} onClick={onDone}>
                Done
              </Button>
              <Button variant="primary" className={styles.cta} href={launchHref}>
                Go to backpack
              </Button>
            </>
          ) : (
            <>
              <Button variant="inverse" className={styles.cta} onClick={onDone}>
                My Items
              </Button>
              <Button
                variant="primary"
                className={styles.cta}
                href={launchHref}
                target="_blank"
                rel="noreferrer"
              >
                Try in World
                <ShopJumpInIcon />
              </Button>
            </>
          )}
        </div>
      </section>
    </main>
  )
}
