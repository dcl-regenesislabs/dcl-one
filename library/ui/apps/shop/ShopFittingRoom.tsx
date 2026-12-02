// from: shop@94584a5c:app/src/components/FittingRoom/FittingRoom.tsx
// Try the item on together with the wearables already in the cart: one per slot (equipping one swaps
// out what held its slot), emotes never worn, the body chosen so nothing renders invisible. The 3D
// preview is the wearable-preview iframe; the list works without it, and the stage says when it can't draw.

import type { ReactNode } from 'react'
import { Modal } from '../../components/Modal/Modal'
import { Checkbox } from '../../components/Checkbox/Checkbox'
import { t } from '../../../shop/discovery/intl'
import styles from './ShopFittingRoom.module.css'

type FittingItem = {
  id: string
  name: string
  thumbnail?: string | null
  worn: boolean
  disabled: boolean
  conflict: boolean
  shape: string | null
}
export function ShopFittingRoom({
  items,
  onToggle,
  renderStage,
  onClose
}: {
  items: readonly FittingItem[]
  onToggle: (id: string) => void
  /** Draws the preview with what covers it while it loads and what stands in when the browser can't draw it. */
  renderStage?: (cover: ReactNode, unavailable: ReactNode) => ReactNode
  onClose: () => void
}) {
  return (
    <Modal
      title={t('fittingRoom.title')}
      titleHidden
      closeLabel={t('fittingRoom.close')}
      onClose={onClose}
      className={styles.dialog}
    >
      <div className={styles.root} data-testid="fitting-room">
        <div className={styles.stage}>
          {!renderStage ? (
            <div className={styles.empty} role="status">
              <strong>{t('fittingRoom.emptyStageTitle')}</strong>
              <span>{t('fittingRoom.emptyStageBody')}</span>
            </div>
          ) : (
            renderStage(
              <div className={styles.empty} role="status">
                {t('itemDetail.previewLoading')}
              </div>,
              <div className={styles.empty} role="status">
                <strong>{t('fittingRoom.previewUnavailableTitle')}</strong>
                <span>{t('fittingRoom.previewUnavailableBody')}</span>
              </div>
            )
          )}
        </div>
        <div className={styles.list}>
          <h2>{t('fittingRoom.title')}</h2>
          <p>{t('fittingRoom.sub')}</p>
          <ul>
            {items.map((item) => {
              return (
                <li key={item.id}>
                  <label data-conflict={item.conflict || undefined}>
                    <Checkbox
                      checked={item.worn}
                      disabled={item.disabled}
                      onCheckedChange={() => onToggle(item.id)}
                      aria-label={t('fittingRoom.wear', { name: item.name })}
                    />
                    {item.thumbnail ? (
                      <img src={item.thumbnail} alt="" width={40} height={40} />
                    ) : null}
                    <span className={styles.name}>{item.name}</span>
                    {item.conflict ? (
                      <span className={styles.tag} title={t('fittingRoom.conflictTooltip')}>
                        {t('fittingRoom.onePerSlot')}
                      </span>
                    ) : null}
                    {item.shape ? (
                      <span className={styles.tag}>
                        {t('fittingRoom.shapeOnly', { shape: item.shape })}
                      </span>
                    ) : null}
                  </label>
                </li>
              )
            })}
          </ul>
        </div>
      </div>
    </Modal>
  )
}
