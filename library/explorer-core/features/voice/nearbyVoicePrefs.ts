// Nearby voice preferences kept on this device. Whether you hear others is the engine's
// `Hear Nearby Voice` setting; a device that still stores that choice here hands it over once.

import { getPref, PREF, setPref } from '../../lib/prefs'

const DISABLED_KEY = PREF.voiceDisabled
const VOLUME_KEY = PREF.voiceVolume
const USED_KEY = PREF.voiceUsed

const read = getPref
const write = setPref

/** When this device stores "hear others" as off: the Voice volume to give back to the engine,
 *  which was zeroed with it. Answers once; null otherwise. */
export function takeStoredHearingOff(): number | null {
  if (read(DISABLED_KEY) !== 'true') return null
  write(DISABLED_KEY, 'false')
  const v = Number(read(VOLUME_KEY))
  return Number.isFinite(v) && v > 0 ? v : 100
}

export function markVoiceUsed(): void {
  write(USED_KEY, 'true')
}
