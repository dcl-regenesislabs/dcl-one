import { useId, useState } from 'react';

import { Tooltip } from '@dcl/one-ui';

import Button from '@ui/atoms/Button';

import type { Cycle } from '/shared/types/creator-fund';

import { analytics, misc } from '#preload';
import { useDispatch, useSelector } from '#store';
import { actions } from '/@/modules/store/creatorFund';
import type { CyclePayout, PayoutRow, PayoutStatus } from '/@/modules/store/creatorFund/payouts';
import { MIN_PAYOUT_USDC, formatCycleLabel } from '/@/modules/store/creatorFund/utils';
import { t } from '/@/modules/store/translation/utils';

import { CollapseIcon, ExpandIcon, MapPinIcon, TransactionIcon } from '../icons';

import { formatCount, formatUsdc, placeLocation, placeTitle } from './format';
import { EARN_TOOLTIP } from './parts';
import { useWorldSceneCounts } from './useWorldSceneCounts';
import leaderboard from './LeaderboardTab.module.css';
import parts from './parts.module.css';
import styles from './PayoutsTab.module.css';

const COLUMNS = ['cycle', 'status', 'places', 'amount', 'transaction'] as const;

function Usdc({ amount }: { amount: number | null }) {
  const locale = useSelector(state => state.translation.locale);
  return (
    <span
      className={styles.figure}
      role="cell"
    >
      {amount !== null &&
        t('earn.joined.payouts.table.usdc', { amount: formatUsdc(amount, locale) })}
    </span>
  );
}

function NotEligiblePill() {
  const [pill, setPill] = useState<HTMLSpanElement | null>(null);
  return (
    <Tooltip
      {...EARN_TOOLTIP}
      content={t('earn.joined.payouts.table.not_eligible_tooltip', { amount: MIN_PAYOUT_USDC })}
      anchor={pill}
    >
      <span
        ref={setPill}
        className={styles.statusPill}
        data-status="not_eligible"
        tabIndex={0}
      >
        {t('earn.joined.payouts.table.not_eligible')}
      </span>
    </Tooltip>
  );
}

function StatusPill({ status }: { status: PayoutStatus }) {
  return (
    <span role="cell">
      {status === 'not_eligible' ? (
        <NotEligiblePill />
      ) : (
        <span
          className={styles.statusPill}
          data-status={status}
        >
          {t(`earn.joined.payouts.table.${status}`)}
        </span>
      )}
    </span>
  );
}

function TransactionLink({ url }: { url: string | null }) {
  return (
    <span
      className={styles.transactionCell}
      role="cell"
    >
      {url && (
        <button
          className={styles.transactionButton}
          type="button"
          aria-label={t('earn.joined.payouts.table.view_transaction')}
          onClick={() => {
            void analytics.track('Creator Fund Transaction Viewed', undefined);
            void misc.openExternal(url);
          }}
        >
          <TransactionIcon />
        </button>
      )}
    </span>
  );
}

function PayoutRows({
  payout,
  open,
  onToggle,
  sceneCounts,
}: {
  payout: CyclePayout;
  open: boolean;
  onToggle: () => void;
  sceneCounts: Record<string, number>;
}) {
  const locale = useSelector(state => state.translation.locale);
  const id = useId();
  const placeIds = payout.places.map((_, index) => `${id}-${index}`);
  return (
    <>
      <div
        className={styles.cycleRow}
        role="row"
      >
        <span
          className={styles.cycleCell}
          role="cell"
        >
          <button
            className={styles.disclosure}
            type="button"
            aria-expanded={open}
            aria-controls={open ? placeIds.join(' ') : undefined}
            onClick={onToggle}
          >
            {open ? <CollapseIcon /> : <ExpandIcon />}
            <span className={styles.disclosureLabel}>{formatCycleLabel(payout.cycle, locale)}</span>
          </button>
        </span>
        <StatusPill status={payout.status} />
        <span
          className={styles.figure}
          role="cell"
        >
          {formatCount(payout.places.length, locale)}
        </span>
        <Usdc amount={payout.amount_usdc} />
        <TransactionLink url={payout.tx_url} />
      </div>
      {open &&
        payout.places.map(({ place, status, amount_usdc, tx_url }, index) => (
          <div
            key={place.id}
            className={styles.placeRow}
            id={placeIds[index]}
            role="row"
          >
            <div
              className={styles.placeSpan}
              role="cell"
            >
              <div className={leaderboard.placeCell}>
                <img
                  className={leaderboard.thumbnail}
                  src={place.image ?? undefined}
                  alt=""
                  width={89}
                  height={50}
                  loading="lazy"
                />
                <div className={leaderboard.placeText}>
                  <span
                    className={leaderboard.placeName}
                    title={placeTitle(place)}
                  >
                    {placeTitle(place)}
                  </span>
                  <span className={leaderboard.placeWhere}>
                    <MapPinIcon />
                    <span
                      className={leaderboard.placeWhereText}
                      title={placeLocation(place, sceneCounts[place.world_name ?? ''])}
                    >
                      {placeLocation(place, sceneCounts[place.world_name ?? ''])}
                    </span>
                  </span>
                </div>
              </div>
            </div>
            <StatusPill status={status} />
            <span role="cell" />
            <Usdc amount={amount_usdc} />
            <TransactionLink url={payout.tx_url ? null : tx_url} />
          </div>
        ))}
    </>
  );
}

function UnloadedCycleRow({ cycle }: { cycle: Cycle }) {
  const dispatch = useDispatch();
  const locale = useSelector(state => state.translation.locale);
  const [retrying, setRetrying] = useState(false);
  const retry = () => {
    setRetrying(true);
    void dispatch(actions.fetchCyclePayout(cycle)).finally(() => setRetrying(false));
  };
  return (
    <div
      className={styles.cycleRow}
      role="row"
    >
      <span
        className={styles.cycleCell}
        role="cell"
      >
        <span className={styles.unloadedLabel}>{formatCycleLabel(cycle, locale)}</span>
      </span>
      <span
        className={styles.unloadedCell}
        role="cell"
      >
        <span className={styles.unloadedText}>{t('earn.joined.payouts.table.cycle_error')}</span>
        <Button
          className={parts.retryButton}
          variant="secondary"
          size="sm"
          disabled={retrying}
          onClick={retry}
        >
          {t('earn.errors.retry')}
        </Button>
      </span>
    </div>
  );
}

const isLoaded = (row: PayoutRow): row is CyclePayout => !('failed' in row);

/** The payouts, one disclosure row per cycle with its places; the newest starts open. */
export function PayoutsTable({ payouts }: { payouts: PayoutRow[] }) {
  const [open, setOpen] = useState<ReadonlySet<number>>(() => new Set([payouts[0]?.cycle.id]));
  const sceneCounts = useWorldSceneCounts(
    payouts.filter(isLoaded).flatMap(payout => payout.places.map(entry => entry.place)),
  );
  const toggle = (cycleId: number) =>
    setOpen(current => {
      const next = new Set(current);
      if (!next.delete(cycleId)) next.add(cycleId);
      return next;
    });

  return (
    <div
      className={styles.table}
      role="table"
      aria-label={t('earn.joined.payouts.table.label')}
    >
      <div role="rowgroup">
        <div
          className={styles.headerRow}
          role="row"
        >
          {COLUMNS.map(column => (
            <span
              key={column}
              className={styles.headerCell}
              role="columnheader"
            >
              {t(`earn.joined.payouts.table.${column}`)}
            </span>
          ))}
        </div>
      </div>
      <div role="rowgroup">
        {payouts.map(payout =>
          isLoaded(payout) ? (
            <PayoutRows
              key={payout.cycle.id}
              payout={payout}
              open={open.has(payout.cycle.id)}
              onToggle={() => toggle(payout.cycle.id)}
              sceneCounts={sceneCounts}
            />
          ) : (
            <UnloadedCycleRow
              key={payout.cycle.id}
              cycle={payout.cycle}
            />
          ),
        )}
      </div>
    </div>
  );
}
