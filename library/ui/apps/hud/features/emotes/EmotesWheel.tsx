// Emotes wheel — 10 EmoteSlot cards arranged radially (the card shape tilts outward,
// its silhouette + number stay upright). The centre shows the hovered emote and the hints, and is
// one button over the whole hole that opens the Backpack's Emotes tab. Click a card, or press its
// number, to play it. Built from the Figma-matched EmoteSlot (node 10386-4701).

import { useId, useState } from 'react'
import { catalystThumbUrl } from '@explorer-core/lib/identity'
import { isEditableTarget, keyHintFor, useBindingsSnapshot } from '../../lib/bindingLabels'
import { useWindowKeyDown } from '../../lib/useWindowKeyDown'
import { EmoteSlot, emoteSlotHeight } from './EmoteSlot'
import type { EmotesState } from '../session/useEngineSession'
import closeIcon from '../../assets/chat/close-thin.png'
import styles from './EmotesWheel.module.css'
import { MaskIcon } from '@dcl/one-ui'

const CENTER = 257 // wheel viewport is 514×514 (then HUD-scaled)
const RADIUS = 182 // centre → slot centre
const CARD_W = 134
// The centre button fills the hole to 8px inside the cards' inner edge, on whole pixels: 224px
// across, inside a grown card's edge too (117.7px from the centre).
const CENTER_SIZE = 2 * Math.floor(RADIUS - emoteSlotHeight(CARD_W) / 2 - 8)

export function EmotesWheel({
  emotes,
  onCustomise
}: {
  emotes: EmotesState
  /** Open the Backpack on the Emotes tab ("Customise [E]"). */
  onCustomise?: () => void
}): React.JSX.Element | null {
  const [hover, setHover] = useState<number | null>(null)
  const hintId = useId()
  // the hint names the keys the quick emotes of the first and last slot are bound to
  const snap = useBindingsSnapshot()
  const slotKeys = `[${keyHintFor(snap, 'QuickEmote1') ?? '1'} .. ${keyHintFor(snap, 'QuickEmote0') ?? '0'}]`
  // The wheel closes under the pointer when a slot is clicked, with no mouseleave: the hover
  // ends with the wheel, or the slot is still highlighted when it opens again.
  if (!emotes.open && hover != null) setHover(null)

  // While the wheel is open, E (the on-screen "[E]" shortcut) opens the Backpack's Emotes tab. A
  // slot's number is not read here: it is the engine's quick emote, which arrives as QuickEmoteN
  // (useEngineSession) from the numpad or the top row, wherever the player bound it.
  useWindowKeyDown(
    (e) => {
      // a repeat is E held since before the wheel opened, for a scene's action
      if (e.repeat || e.ctrlKey || e.metaKey || e.altKey || isEditableTarget(e.target)) return
      if (e.key === 'e' || e.key === 'E') {
        e.preventDefault()
        onCustomise?.()
      }
    },
    { capture: false, enabled: emotes.open && onCustomise != null }
  )

  if (!emotes.open) return null

  // number 1 at top (−90°), clockwise; 0 sits just left of 1.
  const slots = Array.from({ length: 10 }, (_, k) => {
    const num = (k + 1) % 10
    return { k, num, deg: -90 + k * 36, emote: emotes.list.find((e) => e.slot === num) ?? null }
  })
  const hovered = hover != null ? emotes.list.find((e) => e.slot === hover) : null

  return (
    <div className={styles.backdrop} onClick={emotes.toggle}>
      <div className={styles.wheel} onClick={(e) => e.stopPropagation()}>
        <button type="button" className={styles.close} aria-label="Close emotes" onClick={emotes.toggle}>
          <MaskIcon src={closeIcon} size={14} />
        </button>

        {slots.map(({ num, deg, emote }) => {
          const rad = (deg * Math.PI) / 180
          const cx = CENTER + RADIUS * Math.cos(rad)
          const cy = CENTER + RADIUS * Math.sin(rad)
          return (
            <div
              key={num}
              role="button"
              aria-label={`Emote slot ${num}${emote ? `: ${emote.name}` : ''}`}
              data-ui-sound={emote ? undefined : 'off'}
              className={`${styles.slotPos} ${hover === num ? styles.slotHover : ''} ${emote ? '' : styles.slotEmpty}`.trim()}
              style={{ left: `${cx}px`, top: `${cy}px` }}
              onMouseEnter={() => emote && setHover(num)}
              onMouseLeave={() => setHover((h) => (h === num ? null : h))}
              onClick={() => emote && emotes.play(emote.urn)}
            >
              <EmoteSlot
                thumbnail={emote ? catalystThumbUrl(emote.urn) : undefined}
                rarity={emote?.rarity ?? 'base'}
                number={num}
                rotate={deg + 90}
                width={CARD_W}
                wheel
                highlighted={hover === num}
              />
            </div>
          )
        })}

        {/* the pointer crosses the centre on its way between slots: it presses, with no highlight sound */}
        <button
          type="button"
          className={styles.center}
          style={{ width: CENTER_SIZE, height: CENTER_SIZE }}
          aria-label="Customise [E]"
          aria-describedby={hintId}
          data-ui-sound="press"
          onClick={onCustomise}
        >
          <span className={styles.centerText}>
            <span className={styles.hoverName}>{hovered?.name ?? ' '}</span>
            <span className={styles.title}>EMOTES</span>
            <span className={styles.customise}>Customise [E]</span>
            <span id={hintId} className={styles.hint}>
              Press <b>{slotKeys}</b> to play a slot's emote
            </span>
          </span>
        </button>
      </div>
    </div>
  )
}
