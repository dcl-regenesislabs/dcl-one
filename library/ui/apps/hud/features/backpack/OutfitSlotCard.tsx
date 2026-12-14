import { MaskIcon, Skeleton, Spinner } from '@dcl/one-ui'
import type { Outfit } from '@explorer-core/engine/protocol'
import outfitEmptyArt from '../../assets/backpack/outfit-empty.webp'
import outfitArt from '../../assets/backpack/outfit-container.webp'
import addGradient from '../../assets/backpack/add-gradient.webp'
import deleteIcon from '../../assets/backpack/icon-delete.webp'
import silhouette1 from '../../assets/backpack/silhouette-1.webp'
import silhouette2 from '../../assets/backpack/silhouette-2.webp'
import silhouette3 from '../../assets/backpack/silhouette-3.webp'
import silhouette4 from '../../assets/backpack/silhouette-4.webp'
import silhouette5 from '../../assets/backpack/silhouette-5.webp'
import styles from './BackpackPage.module.css'

const SILHOUETTES = [silhouette1, silhouette2, silhouette3, silhouette4, silhouette5]

// One Saved-Outfits slot: an empty slot (silhouette; the first slot invites saving while no
// outfit is saved, and any empty slot does on hover), or a saved
// outfit with a delete button and an EQUIP button shown on hover or keyboard focus, inside the
// slot. A click shows the outfit on the avatar without equipping it. A slot is a skeleton until
// the saved outfits arrive and a spinner while its outfit is saved or deleted; while the avatar
// loads an outfit, shown or equipped, the spinner is in that slot's EQUIP button and no slot
// answers.
export function OutfitSlotCard({
  index,
  outfit,
  thumbnail,
  firstEmpty,
  equipped,
  loading,
  busy,
  equipping,
  inert,
  onSave,
  onPreview,
  onEquip,
  onDelete
}: {
  index: number
  outfit: Outfit | null
  thumbnail?: string
  firstEmpty: boolean
  equipped: boolean
  loading: boolean
  busy: 'save' | 'delete' | null
  /** The avatar is loading this slot's outfit, shown or equipped. */
  equipping: boolean
  /** Another slot's outfit is being saved, deleted or put on: this one answers nothing. */
  inert: boolean
  onSave: () => void
  onPreview: () => void
  onEquip: () => void
  onDelete: () => void
}): React.JSX.Element {
  if (loading) {
    return (
      <div className={`${styles.outfitSlot} ${styles.outfitLocked}`}>
        <Skeleton tone="sweep" className={styles.outfitSkeleton} />
      </div>
    )
  }
  if (busy != null) {
    return (
      <div
        className={`${styles.outfitSlot} ${styles.outfitBusy}`}
        style={{ backgroundImage: `url(${outfit ? outfitArt : outfitEmptyArt})` }}
        role="group"
        aria-label={`${busy === 'save' ? 'Saving' : 'Deleting'} outfit ${index + 1}`}
        aria-busy="true"
      >
        <Spinner variant="thin" size={50} />
      </div>
    )
  }
  if (!outfit) {
    return (
      <button
        type="button"
        className={`${styles.outfitSlot} ${styles.outfitEmpty} ${firstEmpty && !inert ? styles.outfitFirstEmpty : ''} ${inert ? styles.outfitLocked : ''}`.trim()}
        style={{ backgroundImage: `url(${outfitEmptyArt})` }}
        disabled={inert}
        onClick={onSave}
        aria-label={`Save outfit in slot ${index + 1}`}
      >
        <span className={styles.outfitSilhouette} style={{ maskImage: `url(${SILHOUETTES[index % 5]})`, WebkitMaskImage: `url(${SILHOUETTES[index % 5]})` }} aria-hidden="true" />
        <span className={styles.outfitEmptyLabel}>Empty<br />Slot</span>
        <span className={styles.outfitSave}>
          <img src={addGradient} alt="" width={52} height={52} />
          SAVE OUTFIT
        </span>
      </button>
    )
  }
  return (
    <div className={`${styles.outfitSlot} ${styles.outfitFull} ${equipped ? styles.outfitEquipped : ''} ${equipping ? styles.outfitEquipping : ''} ${inert ? styles.outfitLocked : ''}`.trim()}>
      <span className={styles.outfitHover} aria-hidden="true" />
      <span className={styles.outfitArt} style={{ backgroundImage: `url(${outfitArt})` }} aria-hidden="true">
        {thumbnail != null ? (
          <img className={styles.outfitPicture} src={thumbnail} alt="" />
        ) : (
          <span className={styles.outfitNoPicture} style={{ maskImage: `url(${silhouette1})`, WebkitMaskImage: `url(${silhouette1})` }} />
        )}
      </span>
      {/* the card's own button starts under the delete button's strip: the two never share an area */}
      <button type="button" className={styles.outfitThumbs} disabled={equipping || inert} onClick={onPreview} aria-label={`Outfit ${index + 1}`} />
      <span className={styles.outfitRing} aria-hidden="true" />
      <button type="button" className={styles.outfitDelete} disabled={equipping || inert} onClick={onDelete} aria-label={`Delete Outfit ${index + 1}`}>
        <MaskIcon src={deleteIcon} size={24} />
      </button>
      <button type="button" className={styles.outfitEquipBtn} disabled={equipping || inert} aria-busy={equipping} aria-label="EQUIP" data-ui-sound="equip" onClick={onEquip}>
        {equipping ? <Spinner variant="thin" size={20} style={{ '--spinner-arc': 'var(--text)' } as React.CSSProperties} /> : 'EQUIP'}
      </button>
    </div>
  )
}
