// Nearby voice popover beside the navigation column's voice button: hear others on/off, their
// volume, and a Speak toggle. It opens up and to the right of the button, its bottom level with the
// button's, as unity-explorer's. Closes on an outside
// click or Cancel; turning hearing off closes it too.

import { MaskIcon, Slider, Switch } from '@dcl/one-ui'
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { registerCancelLayer } from '@explorer-core/lib/cancelLayers'
import hearIcon from '../../assets/voice/hear.webp'
import speakerIcon from '../../assets/voice/speaker.webp'
import speakIcon from '../../assets/voice/speak.webp'
import speakingIcon from '../../assets/voice/speaking.webp'
import styles from './NearbyVoiceWidget.module.css'
import { NEARBY_VOICE_BLOCKED } from './NearbyVoiceRefusals'

export function NearbyVoiceWidget({
  anchor,
  hearing,
  onHearingChange,
  volume,
  onVolumeChange,
  speaking,
  keyHeld,
  talking,
  micAvailable,
  blocked,
  onSpeakToggle,
  talkKey,
  onClose
}: {
  /** The sidebar voice button the popover sits beside. */
  anchor: HTMLElement | null
  hearing: boolean
  onHearingChange: (on: boolean) => void
  /** 0–100. */
  volume: number
  onVolumeChange: (volume: number) => void
  /** The mic is open. */
  speaking: boolean
  /** A press of the talk key is holding the mic open: its release closes it. */
  keyHeld: boolean
  /** Voice is being picked up right now. */
  talking: boolean
  micAvailable: boolean
  /** The scene the player stands in turns nearby voice off. */
  blocked: boolean
  onSpeakToggle: () => void
  /** The push-to-talk key's label, when it has one. */
  talkKey?: string
  onClose: () => void
}): React.JSX.Element {
  const ref = useRef<HTMLDivElement>(null)
  const [top, setTop] = useState<number | null>(null)
  const [left, setLeft] = useState(0)

  useLayoutEffect(() => {
    if (anchor == null) return
    const r = anchor.getBoundingClientRect()
    // The button is 42 reference px, so its measured size carries the HUD's scale. The panel's
    // bottom is the button's (the CSS hangs the panel above `top`), kept on screen.
    const unit = r.height / 42
    setTop(Math.min(r.bottom, window.innerHeight - 8 * unit))
    // 12px right of the button
    setLeft(r.right + 12 * unit)
  }, [anchor])

  // pointerdown, not mousedown: the engine canvas prevents default on pointerdown, which drops
  // the compatibility mouse events, so a click on the world would never reach a mousedown listener
  useEffect(() => {
    const onDown = (e: PointerEvent): void => {
      const t = e.target as Node
      if (ref.current?.contains(t) || anchor?.contains(t)) return
      onClose()
    }
    document.addEventListener('pointerdown', onDown, true)
    const off = registerCancelLayer(onClose)
    return () => {
      document.removeEventListener('pointerdown', onDown, true)
      off()
    }
  }, [anchor, onClose])

  return (
    <div ref={ref} className={styles.panel} role="dialog" aria-label="Nearby voice" style={{ top: top ?? -9999, left }}>
      <div className={styles.title}>NEARBY VOICE</div>
      <div className={styles.divider} role="separator" />
      <div className={styles.row}>
        <MaskIcon src={hearIcon} size={20} />
        <span className={styles.label}>Hear others</span>
        <Switch appearance="hud" size="sm" checked={hearing} onCheckedChange={onHearingChange} label="Hear others" labelHidden />
      </div>
      {hearing && (
        <>
          <div className={styles.row}>
            <MaskIcon src={speakerIcon} size={20} />
            <div className={styles.slider}>
              <Slider variant="rail" value={volume} onChange={onVolumeChange} aria-label="Voice volume" />
            </div>
          </div>
          <button
            type="button"
            className={`${styles.speak} ${speaking ? styles.speakOn : ''} ${speaking && talking ? styles.speakLive : ''}`.trim()}
            aria-pressed={speaking}
            disabled={!micAvailable || blocked}
            onClick={onSpeakToggle}
          >
            {speaking ? (
              <>
                <img src={speakingIcon} alt="" width={25} height={25} />
                <span className={styles.speakingText}>Speaking</span>
              </>
            ) : (
              <>
                <MaskIcon src={speakIcon} size={20} />
                Speak
              </>
            )}
          </button>
          <div className={styles.hint}>
            {blocked ? (
              NEARBY_VOICE_BLOCKED
            ) : !micAvailable ? (
              'No microphone available'
            ) : talkKey == null ? null : speaking ? (
              <>
                {keyHeld ? 'Release' : 'Press'} <span className={styles.key}>[{talkKey}]</span> to stop speaking
              </>
            ) : (
              <>
                Hold <span className={styles.key}>[{talkKey}]</span> to speak momentarily
              </>
            )}
          </div>
        </>
      )}
    </div>
  )
}
