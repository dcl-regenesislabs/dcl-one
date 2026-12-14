// SkyboxTime — the minimap's Night/Day footer, as unity-explorer's minimap draws it: the
// time of day beside its button; the button shows or hides the Auto switch and the time slider.
// Auto lets the engine's day cycle run and locks the slider; where the scene holds the time of day
// both are off.

import { Slider, Switch } from '@dcl/one-ui'
import { useEffect } from 'react'
import type { SkyboxState } from '../session/useEngineSession'
import skyboxArt from '../../assets/minimap/skybox.webp'
import skyboxOnArt from '../../assets/minimap/skybox-on.png'
import styles from './SkyboxTime.module.css'

export function formatHours(hours: number): string {
  const total = Math.round(hours * 60) % (24 * 60)
  return `${String(Math.floor(total / 60)).padStart(2, '0')}:${String(total % 60).padStart(2, '0')}`
}

export function SkyboxTime({ skybox }: { skybox: SkyboxState }): React.JSX.Element {
  const { watch } = skybox
  // the engine reports the time of day while the footer shows it
  useEffect(() => watch(), [watch])
  const slider = !skybox.progressing && !skybox.sceneLocked
  return (
    <div className={styles.root} data-open={skybox.open} role="group" aria-label="Night/Day">
      <div className={styles.row}>
        <button type="button" className={styles.button} onClick={skybox.toggle} aria-expanded={skybox.open} aria-label="Night/Day" title="Night/Day">
          <img src={skybox.open ? skyboxOnArt : skyboxArt} alt="" draggable={false} />
        </button>
        <span className={styles.time}>{formatHours(skybox.hours)}</span>
        {skybox.open && (
          <Switch
            appearance="hud"
            size="sm"
            label="Auto"
            className={styles.auto}
            checked={skybox.progressing}
            onCheckedChange={skybox.setProgressing}
            disabled={skybox.sceneLocked}
          />
        )}
      </div>
      {skybox.open && (
        <div className={styles.slider} data-locked={!slider}>
          <Slider variant="thick" arrows value={skybox.hours} min={0} max={24} step={0.25} onChange={skybox.setHours} disabled={!slider} aria-label="Time of day" />
        </div>
      )}
    </div>
  )
}
