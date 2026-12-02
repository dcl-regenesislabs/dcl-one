import { useState } from 'react'
import checkmark from '../../assets/lobby/checkmark-green.png'
import { lobbyStagePreset } from '@explorer-core/engine/lobbyStage'
import { STAGE_BACKDROPS } from '../lobby/stageBackdrops'
import { moveFocus } from '../../lib/arrowKeys'
import styles from './LobbyStageTab.module.css'

export function LobbyStageTab({ preset, offered, onPick }: { preset: string | null; offered: readonly string[]; onPick: (id: string) => void }): React.JSX.Element {
  const looks = offered.map((id) => lobbyStagePreset(id))
  const chosen = looks.find((p) => p.id === preset)?.id ?? looks[0]?.id ?? null
  const [hovered, setHovered] = useState<string | null>(null)
  const shown = hovered ?? chosen
  return (
    <div className={styles.tab}>
      <h2 className={styles.title}>Background</h2>
      {shown != null && <img className={styles.preview} src={STAGE_BACKDROPS[shown]} alt={lobbyStagePreset(shown).name} />}
      <div
        className={styles.options}
        role="radiogroup"
        aria-label="Lobby background"
        onKeyDown={(e) => {
          const next = moveFocus(e, 'radio')
          if (next != null && looks[next] != null) onPick(looks[next].id)
        }}
      >
        {looks.map((p) => (
          <button
            key={p.id}
            type="button"
            role="radio"
            aria-checked={p.id === chosen}
            tabIndex={p.id === chosen ? 0 : -1}
            title={p.name}
            className={`${styles.option} ${p.id === chosen ? styles.selected : ''}`.trim()}
            onClick={() => onPick(p.id)}
            onMouseEnter={() => setHovered(p.id)}
            onMouseLeave={() => setHovered(null)}
            onFocus={() => setHovered(p.id)}
            onBlur={() => setHovered(null)}
          >
            <img className={styles.thumb} src={STAGE_BACKDROPS[p.id]} alt={p.name} />
            {p.id === chosen && <img className={styles.check} src={checkmark} alt="" width={20} height={20} />}
          </button>
        ))}
      </div>
    </div>
  )
}
