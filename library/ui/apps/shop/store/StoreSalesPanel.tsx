// from: shop@053885fd:app/src/components/StoreSalesPanel/StoreSalesPanel.tsx
// Sales over the page's period, drawn against the period before it or the same days a year earlier. The current
// period's rows are the ones the rest of the page already read; the host reads the comparison window it is asked
// for. Both are filtered to one collection, or one item of it, on the client when one is picked.

import { useMemo, useState } from 'react'
import { Dropdown } from '../../../components/Dropdown/Dropdown'
import { t } from '../../../../shop/discovery/intl'
import { formatUsd, type RateBook, type StoreCurrency } from '../../../../shop/market/manaUsd'
import type { SaleRow } from '../../../../shop/market/sales'
import {
  bucketStarts,
  bucketUnit,
  comparisonRange,
  seriesOf,
  type CompareMode,
  type ResolvedRange,
  type SeriesPoint
} from '../../../../shop/market/storeRange'
import type { StoreCollection } from '../../../../shop/market/storeStats'
import { ShopManaMark } from '../ShopManaMark'
import { StoreSalesChart } from './StoreSalesChart'
import { formatDay, formatSpan } from './format'
import styles from './MyStore.module.css'

const DAY_MS = 86_400_000

type Metric = 'sales' | 'earnings'

function manaOf(wei: bigint): number {
  return Number(wei / 10n ** 14n) / 10_000
}

function formatMana(value: number): string {
  return value >= 10 ? Math.round(value).toLocaleString('en-US') : value.toFixed(2)
}

/** The rows of one collection, and of one item in it, when either is picked. */
function inScope(rows: SaleRow[], collection: string, item: string): SaleRow[] {
  return rows.filter(
    row =>
      (collection === 'all' || row.contractAddress.toLowerCase() === collection) &&
      (item === 'all' || row.itemId === item)
  )
}

export type StoreComparisonRead = { rows: SaleRow[]; truncated: boolean; isFetching: boolean } | null

export function StoreSalesPanel({
  range,
  rows,
  truncated,
  fetching,
  collections,
  compare: compareChoice,
  onCompare,
  comparison,
  currency,
  rateBook,
  onTrack = () => {}
}: {
  range: ResolvedRange
  rows: SaleRow[]
  truncated: boolean
  fetching: boolean
  collections: StoreCollection[]
  /** What the period is drawn against; the host reads that window's rows. */
  compare: CompareMode
  onCompare: (mode: CompareMode) => void
  /** The comparison window's rows, once read; null while there is no window to compare with. */
  comparison: StoreComparisonRead
  currency: StoreCurrency
  rateBook: RateBook
  onTrack?: (event: string, props?: Record<string, unknown>) => void
}) {
  const [metric, setMetric] = useState<Metric>('sales')
  const [collection, setCollection] = useState<string>('all')
  const [item, setItem] = useState<string>('all')
  // A store of one collection has no collection picker, so its items are offered straight away.
  const scoped =
    collection !== 'all'
      ? collections.find(c => c.contractAddress.toLowerCase() === collection)
      : collections.length === 1
        ? collections[0]
        : undefined
  const scopedCollection = scoped ? scoped.contractAddress.toLowerCase() : 'all'

  // All time has no window of its own: it spans what was read, and has nothing before it to compare with.
  const compare: CompareMode = range.from == null ? 'none' : compareChoice
  const from = useMemo(() => {
    if (range.from != null) return range.from
    const oldest = rows.reduce((min, row) => Math.min(min, row.timestamp), range.to)
    return Math.min(oldest, range.to - 29 * DAY_MS)
  }, [range, rows])
  const against = comparisonRange(range, compare)

  const unit = bucketUnit(from, range.to)
  const current = useMemo(() => {
    const starts = bucketStarts(from, range.to, unit)
    return seriesOf(inScope(rows, scopedCollection, item), starts, range.to, rateBook)
  }, [rows, from, range.to, unit, scopedCollection, item, rateBook])

  const againstFrom = against?.from
  const againstTo = against?.to
  const previous = useMemo(() => {
    if (againstFrom == null || againstTo == null || !comparison) return null
    // Laid over the current buckets by position, so it never runs longer than the line it is read against.
    const starts = bucketStarts(againstFrom, againstTo, unit).slice(0, current.length)
    return seriesOf(inScope(comparison.rows, scopedCollection, item), starts, againstTo, rateBook)
  }, [againstFrom, againstTo, comparison, unit, current.length, scopedCollection, item, rateBook])

  const inDollars = currency === 'usd'
  const valueOf = (point: SeriesPoint) =>
    metric === 'sales' ? point.sales : inDollars ? point.earnedUsd : manaOf(point.earnedWei)
  const sum = (points: SeriesPoint[]) =>
    metric === 'sales'
      ? points.reduce((total, point) => total + point.sales, 0)
      : inDollars
        ? points.reduce((total, point) => total + point.earnedUsd, 0)
        : manaOf(points.reduce((total, point) => total + point.earnedWei, 0n))
  const formatValue = (value: number) =>
    metric === 'sales'
      ? Math.round(value).toLocaleString('en-US')
      : inDollars
        ? // Round axis steps read as "$40", not "$40.00"; amounts keep their cents.
          `$${Number.isInteger(value) ? value.toLocaleString('en-US') : formatUsd(value, 'en-US')}`
        : formatMana(value)
  const unpriced =
    metric === 'earnings' && inDollars
      ? [...current, ...(previous ?? [])].reduce((total, point) => total + point.unpriced, 0)
      : 0

  const currentTotal = sum(current)
  const previousTotal = previous ? sum(previous) : null
  const change =
    previousTotal != null && previousTotal > 0 ? Math.round(((currentTotal - previousTotal) / previousTotal) * 100) : null
  const partial = truncated || !!comparison?.truncated
  const hasSales = current.some(point => point.sales > 0) || (previous?.some(point => point.sales > 0) ?? false)
  const manaMark = metric === 'earnings' && !inDollars ? <ShopManaMark network="polygon" size={16} /> : null

  return (
    <section className={styles.panel} aria-labelledby="store-chart-h" data-testid="store-chart-panel">
      <div className={styles.panelHead}>
        <div>
          <h2 className={styles.panelTitle} id="store-chart-h">
            {t('myStore.chart.title')}
          </h2>
          <p className={styles.panelSub}>{t('myStore.chart.sub')}</p>
        </div>
        <div className={styles.chartControls}>
          <div className={styles.segmented} role="group" aria-label={t('myStore.chart.metric')}>
            {(['sales', 'earnings'] as Metric[]).map(key => (
              <button
                key={key}
                type="button"
                className={styles.segment}
                aria-pressed={metric === key}
                onClick={() => {
                  onTrack('Shop Changed Store Chart', { control: 'metric', value: key })
                  setMetric(key)
                }}
                data-testid={`store-chart-metric-${key}`}
              >
                {t(`myStore.chart.${key}`)}
              </button>
            ))}
          </div>
          {range.from != null ? (
            <span className={styles.chartSelect}>
            <Dropdown<CompareMode>
              label={t('myStore.chart.compare')}
              labelHidden
              variant="dark"
              options={[
                { value: 'previous', label: t('myStore.chart.comparePrevious') },
                { value: 'year', label: t('myStore.chart.compareYear') },
                { value: 'none', label: t('myStore.chart.compareNone') }
              ]}
              value={compare}
              onChange={value => {
                onTrack('Shop Changed Store Chart', { control: 'compare', value })
                onCompare(value)
              }}
            />
            </span>
          ) : null}
          {collections.length > 1 ? (
            <span className={styles.chartSelect}>
            <Dropdown<string>
              label={t('myStore.chart.collection')}
              labelHidden
              variant="dark"
              options={[
                { value: 'all', label: t('myStore.chart.allCollections') },
                ...collections.map(c => ({ value: c.contractAddress.toLowerCase(), label: c.name }))
              ]}
              value={collection}
              onChange={value => {
                onTrack('Shop Changed Store Chart', { control: 'collection', value: value === 'all' ? 'all' : 'one' })
                setCollection(value)
                setItem('all')
              }}
            />
            </span>
          ) : null}
          {scoped && scoped.items.length > 1 ? (
            <span className={styles.chartSelect}>
            <Dropdown<string>
              label={t('myStore.chart.item')}
              labelHidden
              variant="dark"
              options={[
                { value: 'all', label: t('myStore.chart.allItems') },
                ...scoped.items.map(i => ({ value: i.itemId, label: i.name }))
              ]}
              value={item}
              onChange={value => {
                onTrack('Shop Changed Store Chart', { control: 'item', value: value === 'all' ? 'all' : 'one' })
                setItem(value)
              }}
            />
            </span>
          ) : null}
        </div>
      </div>

      <div className={styles.totals}>
        <span className={styles.total} data-testid="store-chart-total">
          <b>
            {manaMark}
            {formatValue(currentTotal)}
          </b>
          <span>{formatSpan(from, range.to)}</span>
        </span>
        {previous && against ? (
          <span className={styles.total} data-testid="store-chart-previous">
            <b>
              {manaMark}
              {formatValue(previousTotal ?? 0)}
              {change != null ? (
                <small data-dir={change >= 0 ? 'up' : 'down'}>
                  {t('myStore.chart.change', { pct: `${change > 0 ? '+' : ''}${change}` })}
                </small>
              ) : null}
            </b>
            <span>{formatSpan(against.from, against.to)}</span>
          </span>
        ) : null}
      </div>

      <div className={styles.frame} data-fetching={fetching || comparison?.isFetching ? '' : undefined}>
        {hasSales ? (
          <StoreSalesChart
            current={{
              label: t('myStore.chart.thisPeriod'),
              values: current.map(valueOf),
              starts: current.map(point => point.start)
            }}
            comparison={
              previous
                ? {
                    label: compare === 'year' ? t('myStore.chart.lastYear') : t('myStore.chart.previousPeriod'),
                    values: previous.map(valueOf),
                    starts: previous.map(point => point.start)
                  }
                : null
            }
            formatValue={formatValue}
            formatStart={start => formatDay(start, unit, compare === 'year')}
            formatTick={start => formatDay(start, unit, false)}
            wholeValues={metric === 'sales'}
            ariaLabel={t(metric === 'sales' ? 'myStore.chart.ariaSales' : 'myStore.chart.ariaEarnings', {
              span: formatSpan(from, range.to)
            })}
            dateLabel={t('myStore.chart.date')}
            roleDescription={t('myStore.chart.roleDescription')}
          />
        ) : (
          <p className={styles.note} data-testid="store-chart-empty">
            {t('myStore.chart.empty')}
          </p>
        )}
      </div>

      {partial ? <p className={styles.note}>{t('myStore.chart.partial')}</p> : null}
      {unpriced > 0 && !fetching ? (
        <p className={styles.note}>{t('myStore.chart.unpriced', { count: unpriced })}</p>
      ) : null}
      {unit !== 'day' ? (
        <p className={styles.note}>{t(unit === 'week' ? 'myStore.chart.byWeek' : 'myStore.chart.byMonth')}</p>
      ) : null}
    </section>
  )
}
