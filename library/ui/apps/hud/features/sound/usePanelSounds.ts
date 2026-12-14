// The sounds of the HUD's surfaces opening and closing: the full-screen pages (one sound for the
// first page to open and one for the last to close, so going from one page to another is only
// its tab's sound), the emotes wheel and the friends panel. They follow the surfaces' state
// rather than the controls that change it, so a key opening a page sounds as its button does.
import { useEffect, useRef } from 'react'
import type { UiSound } from '@explorer-core/engine/protocol'

function useOpenSound(open: boolean, play: (sound: UiSound) => void, opened: UiSound, closed: UiSound): void {
  // what the surface was when the HUD mounted is not a change
  const was = useRef(open)
  useEffect(() => {
    if (was.current === open) return
    was.current = open
    play(open ? opened : closed)
  }, [open, play, opened, closed])
}

export function usePanelSounds(play: (sound: UiSound) => void, open: { page: boolean; emotes: boolean; friends: boolean }): void {
  useOpenSound(open.page, play, 'menuOpen', 'menuClose')
  useOpenSound(open.emotes, play, 'emoteWheelOpen', 'emoteWheelClose')
  useOpenSound(open.friends, play, 'friendsOpen', 'friendsClose')
}
