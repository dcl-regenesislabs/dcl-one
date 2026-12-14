// AudioPanel — the panel the Volume button opens: unity-explorer's AUDIO menu, four sliders over the
// engine's volume settings. "In-World Music & SFX" moves the scenes' sounds and their streams together,
// as unity-explorer's moves its World and Music channels together. A slider whose setting the engine
// does not list is not drawn. The bar places it and closes it.

import { MenuPanel, Slider } from '@dcl/one-ui'
import type { EngineSession } from '../../session/useEngineSession'
import styles from './AudioPanel.module.css'

/** Each slider's label and the engine settings it sets (`volume_settings.rs`: "<name> Volume"); the
 *  first one's value is the one drawn. */
const SLIDERS: ReadonlyArray<{ label: string; settings: readonly string[] }> = [
  { label: 'Master', settings: ['Master Volume'] },
  { label: 'In-World Music & SFX', settings: ['Scene Volume', 'Streaming Volume'] },
  { label: 'UI SFX', settings: ['System Volume'] },
  { label: 'Avatar & Emotes SFX', settings: ['Avatar Volume'] }
]

export function AudioPanel({ settings }: { settings: EngineSession['settings'] }): React.JSX.Element {
  return (
    <MenuPanel label="Volume" title="AUDIO">
      <div className={styles.list}>
        {SLIDERS.map(({ label, settings: names }) => {
          const shown = settings.list.find((s) => s.name === names[0])
          if (shown == null) return null
          return (
            <div key={label} className={styles.item}>
              <span className={styles.label}>{label}</span>
              <div className={styles.slider}>
                <Slider
                  variant="rail"
                  value={shown.value}
                  min={shown.minValue}
                  max={shown.maxValue}
                  step={shown.stepSize || 1}
                  onChange={(v) => names.forEach((name) => settings.set(name, v))}
                  aria-label={label}
                />
              </div>
            </div>
          )
        })}
      </div>
    </MenuPanel>
  )
}
