import { useState } from 'react'
import checkmark from '../../assets/lobby/checkmark-green.png'
import { lobbyStagePreset } from '@explorer-core/engine/lobbyStage'
import { STAGE_BACKDROPS } from '../lobby/stageBackdrops'
import { moveFocus } from '../../lib/arrowKeys'
import styles from './LobbyStageTab.module.css'

type PreviewFade = { target: string | null; base: string | null; incoming: string | null }

/** The preview fading to another look: `incoming` fades in over `base`. A fade cut short leaves its
 *  picture whole as the base of the next, and nothing fades from or to an empty preview. */
export function fadeTo(fade: PreviewFade, target: string | null): PreviewFade {
  if (target === fade.target) return fade
  const base = fade.incoming ?? fade.base
  if (base == null || target == null) return { target, base: target, incoming: null }
  return { target, base, incoming: target }
}

export function LobbyStageTab({ preset, offered, onPick }: { preset: string | null; offered: readonly string[]; onPick: (id: string) => void }): React.JSX.Element {
  const looks = offered.map((id) => lobbyStagePreset(id))
  const chosen = looks.find((p) => p.id === preset)?.id ?? looks[0]?.id ?? null
  const [hovered, setHovered] = useState<string | null>(null)
  const shown = hovered ?? chosen
  const [fade, setFade] = useState<PreviewFade>({ target: shown, base: shown, incoming: null })
  if (fade.target !== shown) setFade(fadeTo(fade, shown))
  return (
    <div className={styles.tab}>
      <h2 className={styles.title}>Background</h2>
      {fade.base != null && shown != null && (
        <div className={styles.preview} role="img" aria-label={lobbyStagePreset(shown).name}>
          <img className={styles.previewPicture} src={STAGE_BACKDROPS[fade.base]} alt="" />
          {fade.incoming != null && (
            <img
              key={fade.incoming}
              className={`${styles.previewPicture} ${styles.previewIncoming}`}
              src={STAGE_BACKDROPS[fade.incoming]}
              alt=""
              onAnimationEnd={() => setFade((now) => (now.incoming == null ? now : { target: now.target, base: now.incoming, incoming: null }))}
            />
          )}
        </div>
      )}
      {looks.length === 0 ? (
        <p className={styles.empty} role="status">
          Loading backgrounds…
        </p>
      ) : (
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
      )}
    </div>
  )
}
