// from: shop@053885fd:app/src/pages/MyStore.tsx (Panel, PanelHead, the feeds, SaleItem, Buyer, Face, ListFoot),
//       app/src/components/SortHeader/SortHeader.tsx
// The store's panels and the tables inside them: a dark panel with its head, a sortable column header, a list's
// foot with the count and the pager, and the item and person cells the tables share.

import type { ReactNode } from 'react'
import { GeneralDownArrow } from '../../../foundations/icons/general'
import { Pager } from '../../../components/Pager/Pager'
import { ProfilePic } from '../../../components/ProfilePic/ProfilePic'
import { t } from '../../../../shop/discovery/intl'
import type { SortDir } from '../../../../shop/market/tableSort'
import styles from './MyStore.module.css'

export function StorePanel({
  title,
  titleId,
  sub,
  hint,
  actions,
  align,
  children,
  id,
  testId
}: {
  title: ReactNode
  titleId: string
  /** A line under the title. */
  sub?: ReactNode
  /** A line on the right of the head, beside the actions. */
  hint?: ReactNode
  actions?: ReactNode
  /** How the head's two sides line up; `start` when the title has a line under it. */
  align?: 'start' | 'baseline' | 'center'
  children: ReactNode
  id?: string
  testId?: string
}) {
  return (
    <section className={styles.panel} aria-labelledby={titleId} id={id} data-testid={testId}>
      <div className={styles.panelHead} data-align={align ?? (sub ? 'start' : 'center')}>
        <div>
          <h2 className={styles.panelTitle} id={titleId}>
            {title}
          </h2>
          {sub ? <p className={styles.panelSub}>{sub}</p> : null}
        </div>
        {hint || actions ? (
          <div className={styles.headActions}>
            {hint ? <span className={styles.panelHint}>{hint}</span> : null}
            {actions}
          </div>
        ) : null}
      </div>
      {children}
    </section>
  )
}

/** The sort a column is under, as `aria-sort` reads it. */
export function ariaSort(dir: SortDir | undefined): 'ascending' | 'descending' | undefined {
  return dir === 'asc' ? 'ascending' : dir === 'desc' ? 'descending' : undefined
}

/** A column label that sorts its table. The arrow is always drawn, faintly when idle, so touch screens can find it. */
export function StoreSortHeader({
  label,
  dir,
  onSort,
  align = 'left',
  testId
}: {
  label: string
  /** The direction in force when this column is the sorted one; undefined otherwise. */
  dir?: SortDir
  onSort: () => void
  align?: 'left' | 'right'
  testId?: string
}) {
  return (
    <button
      type="button"
      className={styles.sortHeader}
      onClick={onSort}
      data-dir={dir}
      data-align={align}
      data-testid={testId}
      aria-label={t(
        dir === 'asc' ? 'myStore.sortedAsc' : dir === 'desc' ? 'myStore.sortedDesc' : 'myStore.sortColumn',
        { column: label }
      )}
    >
      {label}
      <GeneralDownArrow size={12} className={styles.sortArrow} aria-hidden />
    </button>
  )
}

/** A table on the page: fixed columns from the header's widths, the design's 2px gaps between rows. */
export function StoreFeed({
  columns,
  children,
  minWidth,
  compact,
  label
}: {
  /** One header cell per column; `width` fixes it, the rest share what is left. */
  columns: { key: string; head: ReactNode; width?: string; align?: 'left' | 'right' | 'center'; sort?: SortDir }[]
  children: ReactNode
  minWidth?: number
  compact?: boolean
  label?: string
}) {
  return (
    <div className={styles.feedWrap}>
      <table
        className={styles.feed}
        style={minWidth ? { minWidth } : undefined}
        data-compact={compact || undefined}
        aria-label={label}
      >
        <thead>
          <tr>
            {columns.map(column => (
              <th
                key={column.key}
                scope="col"
                style={column.width ? { width: column.width } : undefined}
                data-align={column.align}
                aria-sort={ariaSort(column.sort)}
              >
                {column.head}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>{children}</tbody>
      </table>
    </div>
  )
}

/** What a list shows under its rows: how much of it is on screen, and the pager. */
export function StoreListFoot({
  summary,
  page,
  pages,
  onPage,
  name
}: {
  summary?: ReactNode
  page: number
  pages: number
  onPage: (page: number) => void
  /** Names the pager for tests and for its landmark. */
  name: string
}) {
  if (!summary && pages <= 1) return null
  return (
    <div className={styles.listFoot}>
      {summary ? <span>{summary}</span> : null}
      <Pager
        page={page}
        count={pages}
        onChange={onPage}
        variant="catalogue"
        label={t('myStore.pagination')}
        previousLabel={t('myStore.prev')}
        nextLabel={t('myStore.next')}
        className={`store-pager-${name}`}
      />
    </div>
  )
}

export function StoreEmpty({ children, testId }: { children: ReactNode; testId?: string }) {
  return (
    <p className={styles.empty} data-testid={testId}>
      {children}
    </p>
  )
}

export function StoreNote({ children, testId }: { children: ReactNode; testId?: string }) {
  return (
    <p className={styles.note} data-testid={testId}>
      {children}
    </p>
  )
}

/** An item in a table: its picture on the rarity's backdrop and its name, linking to its page when it has one. */
export function StoreItemCell({
  href,
  name,
  thumbnail,
  backdrop,
  below,
  testId,
  onOpen
}: {
  href?: string
  name: string
  thumbnail?: string
  /** The rarity's backdrop behind a transparent picture. */
  backdrop?: string
  /** A second line under the name (a chip, the collection). */
  below?: ReactNode
  testId?: string
  onOpen?: () => void
}) {
  const content = (
    <>
      <span className={styles.saleThumb} style={backdrop ? { backgroundImage: backdrop } : undefined}>
        {thumbnail ? <img src={thumbnail} alt="" loading="lazy" /> : null}
      </span>
      {below ? (
        <span className={styles.saleLines}>
          <span className={styles.saleName}>{name}</span>
          {below}
        </span>
      ) : (
        <span className={styles.saleName}>{name}</span>
      )}
    </>
  )
  return href ? (
    <a
      className={styles.saleItem}
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      onClick={onOpen}
      data-testid={testId}
    >
      {content}
    </a>
  ) : (
    <span className={styles.saleItem}>{content}</span>
  )
}

/** A buyer or owner: their face and name, linking to the account that lists what they hold. */
export function StorePerson({
  href,
  name,
  face,
  testId,
  onOpen
}: {
  href: string
  name: string
  face?: string
  testId?: string
  onOpen?: () => void
}) {
  return (
    <a
      className={styles.buyer}
      href={href}
      target="_blank"
      rel="noopener noreferrer"
      onClick={onOpen}
      data-testid={testId}
    >
      <ProfilePic name={name} alt="" src={face} size={24} ring={false} aria-hidden />
      {name}
    </a>
  )
}

export function StoreRank({ rank, children }: { rank: ReactNode; children: ReactNode }) {
  return (
    <span className={styles.rankCell}>
      <span className={styles.rank}>{rank}</span>
      {children}
    </span>
  )
}

export function StoreMoney({ children }: { children: ReactNode }) {
  return <span className={styles.money}>{children}</span>
}

/** A first sale or a resale, the one fact about a sale row nothing else on the page answers. */
export function StoreSaleKind({ kind }: { kind: 'mint' | 'order' | 'bid' }) {
  return (
    <span className={styles.kind} data-kind={kind === 'mint' ? 'mint' : 'resale'} title={t('myStore.kindHint')}>
      {kind === 'mint' ? t('myStore.kindMint') : t('myStore.kindResale')}
    </span>
  )
}
