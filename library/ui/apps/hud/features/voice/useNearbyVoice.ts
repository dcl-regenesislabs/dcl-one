// Nearby voice state for the sidebar button and its popover: hearing others (the engine's
// `Hear Nearby Voice` setting) and their volume, the mic, and whether we're being heard right now.

import { useCallback, useEffect } from 'react'
import type { EngineSession } from '../session/useEngineSession'
import { markVoiceUsed, takeStoredHearingOff } from '@explorer-core/features/voice/nearbyVoicePrefs'
import { track } from '@explorer-core/lib/analytics'

const VOICE_SETTING = 'Voice Volume'
// Off = 0, On = 1.
const HEAR_SETTING = 'Hear Nearby Voice'

export interface NearbyVoice {
  hearing: boolean
  setHearing: (on: boolean) => void
  volume: number
  setVolume: (volume: number) => void
  speaking: boolean
  /** A press of the mic key is holding the mic open. */
  keyHeld: boolean
  /** The local player's voice is being picked up right now. */
  talking: boolean
  micAvailable: boolean
  toggleSpeak: () => void
  blocked: boolean
}

export function useNearbyVoice(session: EngineSession): NearbyVoice {
  const { load, set } = session.settings
  useEffect(() => load(), [load])
  const hear = session.settings.list.find((s) => s.name === HEAR_SETTING)?.value
  // on until the engine's list says otherwise
  const hearing = hear !== 0
  const volume = session.settings.list.find((s) => s.name === VOICE_SETTING)?.value ?? 100
  const listed = hear != null
  useEffect(() => {
    if (!listed) return
    const stored = takeStoredHearingOff()
    if (stored == null) return
    set(HEAR_SETTING, 0)
    set(VOICE_SETTING, stored)
  }, [listed, set])
  const me = session.profile.data?.address.toLowerCase()
  const talking = me != null && session.chat.speaking.has(me)

  const setVolume = useCallback((v: number) => set(VOICE_SETTING, v), [set])

  const { enabled, toggle } = session.mic
  const setHearing = useCallback((on: boolean) => {
    if (hearing !== on) track('nearby_voice_toggle', { enabled: on })
    set(HEAR_SETTING, on ? 1 : 0)
  }, [set, hearing])

  const toggleSpeak = useCallback(() => {
    if (session.mic.available && !session.mic.sceneBlocked) track('nearby_voice_speak_button', { enabled: !enabled })
    if (!enabled) markVoiceUsed()
    toggle()
  }, [enabled, session.mic.available, session.mic.sceneBlocked, toggle])

  return { hearing, setHearing, volume, setVolume, speaking: enabled, keyHeld: session.mic.keyHeld, talking, micAvailable: session.mic.available, toggleSpeak, blocked: session.mic.sceneBlocked }
}
