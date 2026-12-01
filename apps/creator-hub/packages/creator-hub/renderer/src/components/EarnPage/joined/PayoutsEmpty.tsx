import emptyArt from '/assets/images/earn/payouts-empty.webp';

import { useSelector } from '#store';
import { selectors } from '/@/modules/store/creatorFund';
import { formatPayoutDate } from '/@/modules/store/creatorFund/utils';
import { t } from '/@/modules/store/translation/utils';

import styles from './PayoutsTab.module.css';

/** Before the first payout, over the character art; while a closed cycle is being paid, when it will be. */
export function PayoutsEmpty() {
  const locale = useSelector(state => state.translation.locale);
  const closed = useSelector(selectors.getLatestClosedCycle);
  const dueAt = closed?.payout_at ? new Date(closed.payout_at) : null;
  const processing = !!dueAt && dueAt.getTime() > Date.now();
  return (
    <section className={styles.emptyArea}>
      <img
        className={styles.emptyArt}
        src={emptyArt}
        alt=""
        width={1361}
        height={822}
      />
      <div className={styles.emptyCopy}>
        <div className={styles.emptyHead}>
          <h2 className={styles.emptyTitle}>{t('earn.joined.payouts.empty.title')}</h2>
          <p className={styles.emptyLine}>{t('earn.joined.payouts.empty.first_payout')}</p>
        </div>
        {processing && (
          <p className={styles.emptyBody}>
            {t('earn.joined.payouts.empty.processing', { date: formatPayoutDate(dueAt, locale) })}
          </p>
        )}
      </div>
    </section>
  );
}
