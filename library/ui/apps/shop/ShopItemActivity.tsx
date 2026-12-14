// The item page's activity, drawn as the design system's pdp-activity (an item's listings, owners and offers in one
// block of tabs, each sorted from a dropdown, five rows a page with a "Showing" summary and the pagination; on a phone
// every row is a stacked card) and pdp-sales-table (the latest sales). The caller reads the data, sorts and pages it,
// and hands over the rows, its routes and its router's link.
import { useId, type ComponentType, type MouseEvent, type ReactNode } from 'react'
import { Button } from '../../components/Button/Button'
import { Dropdown } from '../../components/Dropdown/Dropdown'
import { EmptyState } from '../../components/EmptyState/EmptyState'
import { Skeleton } from '../../components/Skeleton/Skeleton'
import { Pager } from '../../components/Pager/Pager'
import { ProfilePic } from '../../components/ProfilePic/ProfilePic'
import type { ShopCardLinkProps } from '../../components/ShopCard/ShopCard'
import { Tabs } from '../../components/Tabs/Tabs'
import { TabsBar } from '../../components/TabsBar/TabsBar'
import { GeneralRightArrow } from '../../foundations/icons/general'
import { ShopOffer, ShopSale } from '../../foundations/icons/shop'
import { useMediaQuery } from '../../hooks/useMediaQuery'
import { pdpText } from '../../../shop/detail/lib/copy'
import { t } from '../../../shop/discovery/intl'
import { shortAddress } from '../../../shop/model/address'
import type { ManaWei } from '../../../shop/model/money'
import { ShopCatalogueManaAmount } from './ShopCataloguePrice'
import { ShopManaMark } from './ShopManaMark'
import { useCurrencyTipsOn } from '../../components/CurrencyTip/CurrencyTip'
import styles from './ShopItemActivity.module.css'

/** Rows a page, in every tab and in the latest sales. */
export const SHOP_ACTIVITY_PAGE = 5

export type ShopActivityTab = 'listings' | 'owners' | 'offers'
export const SHOP_LISTING_SORTS = ['cheapest', 'mostExpensive', 'issueNumber'] as const
export type ShopListingSort = (typeof SHOP_LISTING_SORTS)[number]
export const SHOP_OWNER_SORTS = ['issueNumber', 'latestIssued'] as const
export type ShopOwnerSort = (typeof SHOP_OWNER_SORTS)[number]
export const SHOP_OFFER_SORTS = ['highest', 'newest'] as const
export type ShopOfferSort = (typeof SHOP_OFFER_SORTS)[number]

export type ShopActivityNetwork = 'polygon' | 'ethereum'

/** A listing: its token page (`href`), and `own` when the visitor is its seller (a link to it, not BUY). */
export type ShopActivityListingRow = {
  key: string
  tokenId: string
  seller: string | null
  issuedId: string | null
  mana: ManaWei | null
  expires: string
  href: string
  own: boolean
}
export type ShopActivityOwnerRow = { key: string; owner: string; issuedId: string | null; href: string }
export type ShopActivityOfferRow = { key: string; bidder: string; mana: ManaWei | null; expires: string }
export type ShopSaleRow = {
  key: string
  seller: string
  buyer: string
  type: string
  when: string
  mana: ManaWei
  network: ShopActivityNetwork
}

/** An account's name and picture, as the caller read them; an account without one shows its short address. */
export type ShopActivityProfile = { name?: string | null; picture?: string | null }

/** The caller's router (its link, the page of an account) and the profiles it read, by lowercase address. */
type Routing = {
  Link: ComponentType<ShopCardLinkProps>
  accountHref(address: string): string
  profiles: Record<string, ShopActivityProfile>
}

type Paging = { page: number; total: number; onPage(page: number): void }

/** Figma pdp-activity's phone layout, which also collapses the pagination to its counter. */
const PHONE = '(max-width: 767.98px)'

function issueText(issuedId: string | null | undefined): string {
  return issuedId ? pdpText('activity.issue', { issued: issuedId }) : '—'
}

/** table-footer: the "Showing" summary and the pagination (the counter on a phone). */
export function ShopActivityFooter({
  page,
  total,
  onPage,
  label,
  previousLabel = pdpText('activity.previous'),
  nextLabel = pdpText('activity.next'),
  pageSize = SHOP_ACTIVITY_PAGE
}: Paging & { label: string; previousLabel?: string; nextLabel?: string; pageSize?: number }) {
  const count = Math.max(1, Math.ceil(total / pageSize))
  const phone = useMediaQuery(PHONE)
  const from = total === 0 ? 0 : page * pageSize + 1
  const to = Math.min(total, (page + 1) * pageSize)
  return (
    <div className={styles.footer}>
      <p className={styles.summary}>{pdpText('activity.showing', { from, to, total })}</p>
      {count > 1 ? (
        <Pager
          variant="catalogue"
          placement="footer"
          layout={phone ? 'counter' : undefined}
          previousLabel={previousLabel}
          nextLabel={nextLabel}
          page={page}
          count={count}
          label={label}
          onChange={onPage}
        />
      ) : null}
    </div>
  )
}

/** Figma user-cell: the 24px profile picture and the name as a link to the account. */
function UserCell({ address, profiles, Link, accountHref }: Routing & { address: string }) {
  const profile = profiles[address.toLowerCase()]
  const name = profile?.name || shortAddress(address)
  return (
    <Link className={styles.user} href={accountHref(address)} title={address}>
      <ProfilePic size={24} name={name} src={profile?.picture || undefined} alt="" />
      <span className={styles.userName}>{name}</span>
    </Link>
  )
}

/**
 * A MANA figure, or "MANA only" for a listing the feed has no figure for (it is priced when it is bought). `cell` is
 * Figma's table-cell price: the 20px mark beside the `sm` figure.
 */
function ManaPrice({
  mana,
  network,
  size,
  cell = false
}: {
  mana: ManaWei | null
  network: ShopActivityNetwork
  size: 'sm' | 'md'
  cell?: boolean
}) {
  // Under the tips the mark names its MANA on hover, and the note moves to the text (as ShopCataloguePrice's).
  const tips = useCurrencyTipsOn()
  if (mana) return <ShopCatalogueManaAmount wei={mana} network={network} size={size} markSize={cell ? 'lg' : undefined} />
  const note = t('assetCard.manaPriceOnPage')
  return (
    <span className="shop-price" data-kind="mana-at-checkout" title={tips ? undefined : note}>
      <ShopManaMark size={cell ? 20 : 14} network={network} />
      <span title={tips ? note : undefined}>{t('assetCard.manaOnly')}</span>
    </span>
  )
}

function SortDropdown<T extends string>({
  label,
  value,
  options,
  onChange
}: {
  label: string
  value: T
  options: readonly T[]
  onChange(value: T): void
}) {
  return (
    <Dropdown
      variant="semiTransparent"
      className={styles.sort}
      label={label}
      labelHidden
      value={value}
      options={options.map((o) => ({ value: o, label: pdpText(`activity.sort.${o}`) }))}
      onChange={(v) => onChange(v as T)}
    />
  )
}

/** One tab's content: the sort over it (the bar's on desktop), the column titles, the rows and the footer. */
function Panel({
  label,
  sort,
  header,
  action = false,
  chevron = false,
  loading = false,
  empty,
  notice,
  footer,
  children
}: {
  /** The table's name for assistive technology: the tab's. */
  label: string
  sort: ReactNode
  header: string[] | null
  action?: boolean
  chevron?: boolean
  /** Its reads haven't answered: placeholder rows, no summary (never "Showing 0-0 of 0"). */
  loading?: boolean
  empty: ReactNode
  /** Above the rows: a read that failed while others answered. */
  notice?: ReactNode
  footer: ReactNode
  children: ReactNode
}) {
  return (
    <>
      <div className={styles.sortSlot}>{sort}</div>
      {empty ?? (
        <>
          {notice}
          {/* A table to assistive technology (each value read with its column), laid out as the grid. */}
          <div className={styles.table} role="table" aria-label={label} aria-busy={loading || undefined}>
            {header ? (
              <div
                className={styles.header}
                role="row"
                data-action={action || undefined}
                data-chevron={chevron || undefined}
              >
                {header.map((h) => (
                  <span key={h} role="columnheader">
                    {h}
                  </span>
                ))}
                {action || chevron ? <span aria-hidden="true" /> : null}
              </div>
            ) : null}
            <ul className={styles.rows} role="rowgroup">
              {loading
                ? Array.from({ length: SHOP_ACTIVITY_PAGE }, (_, i) => (
                    <li key={i} className={styles.row} aria-hidden="true" data-testid="activity-placeholder">
                      <Skeleton tone="neutral" className={styles.placeholder} />
                    </li>
                  ))
                : children}
            </ul>
          </div>
          {loading ? null : footer}
        </>
      )}
    </>
  )
}

/** A followed link drawn as the design system's button: a plain click goes through the caller's router. */
function follow(href: string, onNavigate?: (href: string) => void) {
  return (event: MouseEvent<HTMLAnchorElement>) => {
    if (!onNavigate) return
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    event.preventDefault()
    onNavigate(href)
  }
}

/** A panel's read failed and nothing is shown yet: say so, with a retry, where the empty state would be. */
function ActivityFailed({
  onRetry,
  message = t('history.loadError'),
  testId = 'activity-error'
}: {
  onRetry(): void
  message?: string
  testId?: string
}) {
  return (
    <p className={styles.failed} role="alert" data-testid={testId}>
      {message}{' '}
      <button type="button" className={styles.retry} onClick={onRetry}>
        {t('loadMore.retry')}
      </button>
    </p>
  )
}

/** A panel's failed read: its retry, or null while the read stands. */
/** A read that failed, its retry, and (Listings) what the notice over the rows says when some still show. */
type ActivityFailure = { failed?: { onRetry(): void; message?: string } | null }

/**
 * Listings: seller, issue number, price and expiry; BUY on another's listing, a link to the visitor's own. `loaded`
 * once its reads answered, so the empty state never stands in for a pending or failed read (`failed`).
 */
export function ShopActivityListings({
  rows,
  loaded,
  failed,
  sort,
  onSort,
  page,
  total,
  onPage,
  network,
  Link,
  accountHref,
  profiles,
  onNavigate
}: Routing &
  Paging &
  ActivityFailure & {
    rows: ShopActivityListingRow[]
    loaded: boolean
    sort: ShopListingSort
    onSort(sort: ShopListingSort): void
    network: ShopActivityNetwork
    onNavigate?(href: string): void
  }) {
  // Figma's phone Buy is a label alone; the desktop one leads with the sale glyph.
  const phone = useMediaQuery(PHONE)
  return (
    <Panel
      label={pdpText('activity.listings')}
      loading={!loaded && !failed && rows.length === 0}
      sort={
        <SortDropdown
          label={pdpText('activity.sortListings')}
          value={sort}
          options={SHOP_LISTING_SORTS}
          onChange={onSort}
        />
      }
      header={[
        pdpText('activity.seller'),
        pdpText('activity.issueNumber'),
        pdpText('activity.price'),
        pdpText('activity.expires')
      ]}
      action
      empty={
        failed && rows.length === 0 ? (
          <ActivityFailed onRetry={failed.onRetry} />
        ) : loaded && total === 0 ? (
          <EmptyState appearance="shop" variant="inline" title={pdpText('activity.noListings')} />
        ) : null
      }
      // One read failed and another answered: its rows show, and the notice says some may be missing (the failed one
      // may hold the cheapest copy).
      notice={
        failed && rows.length > 0 ? (
          <ActivityFailed
            onRetry={failed.onRetry}
            message={failed.message ?? pdpText('activity.someListingsMissing')}
          />
        ) : null
      }
      footer={
        <ShopActivityFooter page={page} total={total} onPage={onPage} label={pdpText('activity.listings')} />
      }
    >
      {rows.map((r) => (
        <li key={r.key} className={styles.row} data-testid="activity-listing" role="row">
          <span role="cell" className={styles.cell}>
            {r.seller ? (
              <UserCell address={r.seller} profiles={profiles} Link={Link} accountHref={accountHref} />
            ) : (
              '—'
            )}
          </span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>{issueText(r.issuedId)}</span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>
            <ManaPrice mana={r.mana} network={network} size="sm" cell />
          </span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>{r.expires}</span>
          <span role="cell" className={styles.action}>
            <span className={`${styles.price} ${styles.mobileOnly}`}>
              <ManaPrice mana={r.mana} network={network} size="md" />
            </span>
            {r.own ? (
              <Link
                className={styles.chevron}
                href={r.href}
                aria-label={pdpText('activity.viewYours', { issued: r.issuedId ?? r.tokenId })}
              >
                <GeneralRightArrow size={20} aria-hidden="true" />
              </Link>
            ) : (
              <Button
                variant="primary"
                size="sm"
                className={styles.buy}
                href={r.href}
                startIcon={phone ? undefined : <ShopSale size={16} aria-hidden="true" />}
                data-testid="activity-buy"
                onClick={follow(r.href, onNavigate)}
              >
                {pdpText('activity.buy')}
              </Button>
            )}
          </span>
          <span role="cell" className={`${styles.meta} ${styles.mobileOnly}`}>
            {issueText(r.issuedId)} · {r.expires}
          </span>
        </li>
      ))}
    </Panel>
  )
}

/** Owners: who holds each copy, by issue number, with a link to the copy. `loaded` once the first page answered. */
export function ShopActivityOwners({
  rows,
  loaded,
  failed,
  sort,
  onSort,
  page,
  total,
  onPage,
  Link,
  accountHref,
  profiles
}: Routing &
  Paging &
  ActivityFailure & {
    rows: ShopActivityOwnerRow[]
    loaded: boolean
    sort: ShopOwnerSort
    onSort(sort: ShopOwnerSort): void
  }) {
  return (
    <Panel
      label={pdpText('activity.owners')}
      loading={!loaded && !failed && rows.length === 0}
      sort={
        <SortDropdown
          label={pdpText('activity.sortOwners')}
          value={sort}
          options={SHOP_OWNER_SORTS}
          onChange={onSort}
        />
      }
      header={[pdpText('activity.owner'), pdpText('activity.issueNumber')]}
      chevron
      empty={
        failed && rows.length === 0 ? (
          <ActivityFailed onRetry={failed.onRetry} />
        ) : loaded && total === 0 ? (
          <EmptyState appearance="shop" variant="inline" title={pdpText('activity.noOwners')} />
        ) : null
      }
      // A page that failed over the rows kept from the last one: they show, and the notice says this page didn't load.
      notice={failed && rows.length > 0 ? <ActivityFailed onRetry={failed.onRetry} /> : null}
      footer={
        <ShopActivityFooter page={page} total={total} onPage={onPage} label={pdpText('activity.owners')} />
      }
    >
      {rows.map((o) => (
        <li key={o.key} className={styles.row} data-kind="owner" data-testid="activity-owner" role="row">
          <span role="cell" className={styles.cell}>
            <UserCell address={o.owner} profiles={profiles} Link={Link} accountHref={accountHref} />
          </span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>{issueText(o.issuedId)}</span>
          <span role="cell" className={styles.action}>
            <span className={styles.issue}>{issueText(o.issuedId)}</span>
            <Link
              className={styles.chevron}
              href={o.href}
              aria-label={pdpText('activity.viewCopy', { issued: o.issuedId ?? o.key })}
            >
              <GeneralRightArrow size={20} aria-hidden="true" />
            </Link>
          </span>
        </li>
      ))}
    </Panel>
  )
}

/** Offers: bidder, price and expiry; with none open, Figma's empty state with a link to make one (`bidHref`). */
export function ShopActivityOffers({
  rows,
  loaded,
  failed,
  sort,
  onSort,
  page,
  total,
  onPage,
  network,
  bidHref,
  Link,
  accountHref,
  profiles,
  onNavigate
}: Routing &
  Paging &
  ActivityFailure & {
    rows: ShopActivityOfferRow[]
    loaded: boolean
    sort: ShopOfferSort
    onSort(sort: ShopOfferSort): void
    network: ShopActivityNetwork
    bidHref: string
    onNavigate?(href: string): void
  }) {
  const offersLoading = !loaded && !failed && rows.length === 0
  return (
    <Panel
      label={pdpText('activity.offers')}
      loading={offersLoading}
      sort={
        <SortDropdown
          label={pdpText('activity.sortOffers')}
          value={sort}
          options={SHOP_OFFER_SORTS}
          onChange={onSort}
        />
      }
      header={
        total || offersLoading
          ? [pdpText('activity.bidder'), pdpText('activity.price'), pdpText('activity.expires')]
          : null
      }
      empty={
        failed && rows.length === 0 ? (
          <ActivityFailed onRetry={failed.onRetry} />
        ) : loaded && total === 0 ? (
          <EmptyState
            variant="inline"
            size="lg"
            className={styles.empty}
            icon={<ShopOffer size={48} aria-hidden="true" />}
            iconWash
            title={pdpText('activity.noOffers')}
            subtitle={pdpText('activity.noOffersLine')}
            actions={
              <Button
                variant="text"
                size="lg"
                href={bidHref}
                data-testid="activity-make-offer"
                onClick={follow(bidHref, onNavigate)}
              >
                {pdpText('activity.makeOffer')}
              </Button>
            }
          />
        ) : null
      }
      notice={failed && rows.length > 0 ? <ActivityFailed onRetry={failed.onRetry} /> : null}
      footer={
        total ? (
          <ShopActivityFooter page={page} total={total} onPage={onPage} label={pdpText('activity.offers')} />
        ) : null
      }
    >
      {rows.map((b) => (
        <li key={b.key} className={styles.row} data-kind="offer" data-testid="activity-offer" role="row">
          <span role="cell" className={styles.cell}>
            <UserCell address={b.bidder} profiles={profiles} Link={Link} accountHref={accountHref} />
          </span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>
            {b.mana ? <ShopCatalogueManaAmount wei={b.mana} network={network} size="sm" markSize="lg" /> : '—'}
          </span>
          <span role="cell" className={`${styles.cell} ${styles.desktopOnly}`}>{b.expires}</span>
          <span role="cell" className={`${styles.action} ${styles.mobileOnly}`}>
            {b.mana ? <ShopCatalogueManaAmount wei={b.mana} network={network} size="md" /> : '—'}
          </span>
          <span role="cell" className={`${styles.meta} ${styles.mobileOnly}`}>{b.expires}</span>
        </li>
      ))}
    </Panel>
  )
}

const TABS: ShopActivityTab[] = ['listings', 'owners', 'offers']

/**
 * Figma pdp-activity: the Listings, Owners and Offers tabs over the open tab's panel (`children`). `id` names the block
 * for a page that scrolls to it; the tabs and the panel take ids of their own, unique to each block. `tabs` narrows the
 * tabs drawn (a visitor who can't trade sees Owners alone).
 */
export function ShopItemActivity({
  id,
  tab,
  onTab,
  tabs = TABS,
  children
}: {
  id?: string
  tab: ShopActivityTab
  onTab(tab: ShopActivityTab): void
  tabs?: readonly ShopActivityTab[]
  children: ReactNode
}) {
  const base = useId()
  const tabId = (t: ShopActivityTab) => `${base}-tab-${t}`
  const panelId = `${base}-panel`
  return (
    <section
      className={styles.activity}
      id={id}
      data-testid="item-activity"
      data-tab={tab}
      aria-label={pdpText('activity.label')}
    >
      <div className={styles.topBar}>
        <TabsBar label={pdpText('activity.label')} variant="plain">
          {tabs.map((each) => (
            <Tabs
              key={each}
              variant="plain"
              label={pdpText(`activity.${each}`)}
              id={tabId(each)}
              aria-controls={panelId}
              selected={tab === each}
              onClick={() => onTab(each)}
            />
          ))}
        </TabsBar>
      </div>
      <div
        className={styles.panel}
        role="tabpanel"
        id={panelId}
        aria-labelledby={tabId(tab)}
      >
        {children}
      </div>
    </section>
  )
}

/**
 * Figma pdp-sales-table: the title, the From · To · Type · When · Price table (on a phone, "seller → buyer" and the
 * price over "Type · When") and the table footer, in the activity block's look. `failed` says a later page failed,
 * with a retry, instead of an empty table that reads as "no more".
 */
export function ShopLatestSales({
  rows,
  page,
  total,
  onPage,
  failed,
  Link,
  accountHref,
  profiles
}: Routing & Paging & { rows: ShopSaleRow[]; failed: { onRetry(): void } | null }) {
  const titleId = useId()
  const user = (address: string) => (
    <UserCell address={address} profiles={profiles} Link={Link} accountHref={accountHref} />
  )
  return (
    <section
      className={`${styles.activity} ${styles.sales}`}
      data-testid="latest-sales"
      aria-labelledby={titleId}
    >
      <h2 id={titleId} className={styles.salesTitle}>
        {t('history.latestSales')}
      </h2>
      {/* A table to assistive technology (each value read with its column), laid out as the grid: the wrapper draws no
          box of its own. */}
      <div className={styles.table} role="table" aria-labelledby={titleId}>
        <div className={styles.header} data-sales role="row">
          <span role="columnheader">{t('history.from')}</span>
          <span role="columnheader">{t('history.to')}</span>
          <span role="columnheader">{t('history.type')}</span>
          <span role="columnheader">{t('history.when')}</span>
          <span role="columnheader">{t('history.price')}</span>
        </div>
        <ul className={styles.rows} role="rowgroup">
          {rows.map((s) => (
            <li key={s.key} className={styles.row} data-kind="sale" data-testid="sale-row" role="row">
              <span className={`${styles.cell} ${styles.parties}`} role="cell">
                {user(s.seller)}
                <GeneralRightArrow size={24} aria-hidden="true" className={styles.mobileOnly} />
                <span className={styles.mobileOnly}>{user(s.buyer)}</span>
              </span>
              <span className={`${styles.cell} ${styles.desktopOnly}`} role="cell">
                {user(s.buyer)}
              </span>
              <span className={`${styles.cell} ${styles.desktopOnly}`} role="cell">
                {s.type}
              </span>
              <span className={`${styles.cell} ${styles.desktopOnly}`} role="cell">
                {s.when}
              </span>
              <span className={`${styles.cell} ${styles.desktopOnly}`} role="cell">
                <ShopCatalogueManaAmount wei={s.mana} network={s.network} size="sm" markSize="lg" />
              </span>
              <span className={`${styles.action} ${styles.mobileOnly}`} role="cell">
                <ShopCatalogueManaAmount wei={s.mana} network={s.network} size="md" />
              </span>
              <span className={`${styles.meta} ${styles.mobileOnly}`} role="cell">
                {s.type} · {s.when}
              </span>
            </li>
          ))}
        </ul>
      </div>
      {failed && rows.length === 0 ? <ActivityFailed onRetry={failed.onRetry} testId="history-error" /> : null}
      <ShopActivityFooter
        page={page}
        total={total}
        onPage={onPage}
        label={t('history.latestSales')}
        previousLabel={t('overview.previous')}
        nextLabel={t('overview.next')}
      />
    </section>
  )
}
