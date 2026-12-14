// from: shop@053885fd:app/src/components/RewardOwnersModal/RewardOwnersModal.tsx
// Sends one new copy of an item to each of the creator's top owners: how many, ranked by what, and which item. The
// copies themselves are issued by the host's issue flow, which this hands the choice to.

import { Button } from '../../../components/Button/Button'
import { Chip } from '../../../components/Chip/Chip'
import { Modal } from '../../../components/Modal/Modal'
import { t } from '../../../../shop/discovery/intl'
import type { TopOwner, TopOwnersSort } from '../../../../shop/market/storeAudience'
import { StoreMana } from './StoreFigures'
import { weiOf } from '../../../../shop/market/sales'
import type { StoreProfiles } from './StoreOverview'
import { personName } from './format'
import styles from './StoreRewardOwners.module.css'

export type StoreRewardItem = {
  contractAddress: string
  itemId: string
  name: string
  thumbnail: string
  collectionName: string
  left: number
}

/** One issue sends at most this many copies. */
export const MAX_COPIES_PER_ISSUE = 50
const COUNTS = [5, 10, 25, MAX_COPIES_PER_ISSUE]
const RANKINGS: TopOwnersSort[] = ['nfts', 'spent', 'recent']

export function StoreRewardOwners({
  ownerCount,
  items,
  count,
  onCount,
  ranking,
  onRanking,
  item,
  onItem,
  recipients,
  loading,
  profiles,
  onContinue,
  onClose
}: {
  /** How many owners there are, which caps the counts offered. */
  ownerCount: number
  /** Every item with copies left, most left first. */
  items: StoreRewardItem[]
  count: number
  onCount: (count: number) => void
  ranking: TopOwnersSort
  onRanking: (ranking: TopOwnersSort) => void
  item: StoreRewardItem | null
  onItem: (item: StoreRewardItem) => void
  /** The owners the choice lands on, the creator left out; read by the host for the count and ranking. */
  recipients: TopOwner[]
  loading: boolean
  profiles: StoreProfiles | undefined
  onContinue: () => void
  onClose: () => void
}) {
  const counts = [...new Set(COUNTS.map(n => Math.min(n, ownerCount)))]
  const enough = !!item && item.left >= recipients.length
  const ready = !!item && enough && recipients.length > 0 && !loading
  return (
    <Modal
      title={t('reward.title')}
      description={t('reward.subtitle')}
      onClose={onClose}
      closeLabel={t('reward.cancel')}
      data-testid="reward-modal"
      actions={
        <>
          <Button variant="outline" onClick={onClose}>
            {t('reward.cancel')}
          </Button>
          <Button disabled={!ready} onClick={onContinue} data-testid="reward-continue">
            {t('reward.continue')}
          </Button>
        </>
      }
    >
      <div className={styles.body}>
        <div className={styles.field}>
          <span className={styles.label} id="reward-count">
            {t('reward.howMany')}
          </span>
          <div className={styles.chips} role="group" aria-labelledby="reward-count">
            {counts.map(shown => (
              <Chip
                key={shown}
                variant="dark"
                label={t('reward.topN', { count: shown })}
                selected={count === shown}
                onClick={() => onCount(shown)}
              />
            ))}
          </div>
        </div>
        <div className={styles.field}>
          <span className={styles.label} id="reward-ranking">
            {t('reward.rankedBy')}
          </span>
          <div className={styles.chips} role="group" aria-labelledby="reward-ranking">
            {RANKINGS.map(key => (
              <Chip
                key={key}
                variant="dark"
                label={t(`reward.ranking.${key}`)}
                selected={ranking === key}
                onClick={() => onRanking(key)}
              />
            ))}
          </div>
        </div>
        <div className={styles.field}>
          <span className={styles.label} id="reward-item">
            {t('reward.item')}
          </span>
          {items.length === 0 ? (
            <p className={styles.note}>{t('reward.noItems')}</p>
          ) : (
            <div className={styles.items} role="group" aria-labelledby="reward-item">
              {items.map(option => (
                <button
                  key={`${option.contractAddress}-${option.itemId}`}
                  type="button"
                  className={styles.item}
                  aria-pressed={item?.contractAddress === option.contractAddress && item.itemId === option.itemId}
                  disabled={option.left < (loading ? count : recipients.length)}
                  onClick={() => onItem(option)}
                  data-testid="reward-item"
                >
                  {option.thumbnail ? <img src={option.thumbnail} alt="" loading="lazy" /> : <span />}
                  <span className={styles.itemText}>
                    <b>{option.name}</b>
                    <span>{t('reward.itemLeft', { collection: option.collectionName, left: option.left })}</span>
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>
        <div className={styles.field}>
          <span className={styles.label}>{t('reward.recipients', { count: recipients.length })}</span>
          <ul className={styles.recipients} data-testid="reward-recipients">
            {recipients.map(owner => (
              <li key={owner.address}>
                {personName(owner.address, profiles?.get(owner.address.toLowerCase())?.name)}{' '}
                <span>
                  {ranking === 'spent' ? (
                    <>
                      {'· '}
                      <StoreMana wei={weiOf(owner.spentWei)} size={12} />
                    </>
                  ) : (
                    t('reward.heldLine', { count: owner.nfts })
                  )}
                </span>
              </li>
            ))}
          </ul>
        </div>
        {item ? (
          <p className={styles.note} data-testid="reward-stock">
            {enough
              ? t('reward.stock', { count: recipients.length, name: item.name, left: item.left })
              : t('reward.notEnough', { name: item.name, left: item.left })}
          </p>
        ) : null}
      </div>
    </Modal>
  )
}
