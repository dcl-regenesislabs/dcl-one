// Everything in the HUD whose controls sound (./uiSounds). The wrapper has no box of its own
// (`display: contents`), so it changes nothing about where its children are laid out. The
// handlers are on the capture phase: a surface that stops a click from reaching what is behind it
// still sounds.
import { useMemo, type ReactNode } from 'react'
import type { UiSound } from '@explorer-core/engine/protocol'
import { uiSoundHandlers } from './uiSounds'

export function UiSoundRoot({ play, children }: { play: (sound: UiSound) => void; children: ReactNode }): React.JSX.Element {
  const handlers = useMemo(() => uiSoundHandlers(play), [play])
  return (
    <div style={{ display: 'contents' }} {...handlers}>
      {children}
    </div>
  )
}
