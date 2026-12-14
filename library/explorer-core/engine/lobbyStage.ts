import { flagJsonPayload } from './featureFlags'
import type { FeatureFlag } from './generated'

/** Every look the engine has, in the order a session offers them. `name` is what the
 *  `alfa-lobby-backgrounds` feature flag calls the look, so renaming one hides it from a payload
 *  that names it. */
export const LOBBY_STAGE_PRESETS = [
  { id: 'game-world', name: 'Game World' },
  { id: 'halloween-2026', name: 'Halloween 2026' },
  { id: 'holidays-2026', name: 'Holidays 2026' }
] as const

export type LobbyStagePreset = (typeof LOBBY_STAGE_PRESETS)[number]
export type LobbyStagePresetId = LobbyStagePreset['id']

/** An unknown or missing id falls back to the first look, as the engine does. */
export function lobbyStagePreset(id: string | null | undefined): LobbyStagePreset {
  return LOBBY_STAGE_PRESETS.find((p) => p.id === id) ?? LOBBY_STAGE_PRESETS[0]
}

/** The ids of a list that are looks, each once, in the list's order. */
export function knownStagePresets(ids: unknown): string[] {
  if (!Array.isArray(ids)) return []
  const known: string[] = []
  for (const id of ids) {
    if (LOBBY_STAGE_PRESETS.some((p) => p.id === id) && !known.includes(id as string)) known.push(id as string)
  }
  return known
}

/** As the stored choice: the player has none, so the session's default look shows. */
export const NO_STAGE_CHOICE = ''

/** The look on show: the stored choice while it is on offer, else the first one offered (the
 *  default). The stored choice is left as it is, so a look offered again later is shown again. */
export function chosenStagePreset(stored: string | null | undefined, offered: readonly string[]): string | null {
  if (stored != null && offered.includes(stored)) return stored
  return offered[0] ?? null
}

export const LOBBY_BACKGROUNDS_FLAG = 'alfa-lobby-backgrounds'
const BACKGROUNDS_VARIANT = 'config'

/** The ids of the looks a session offers, the default one first. The flag's `config` variant
 *  carries `{ "default": "Game World", "available": ["Game World", "Halloween 2026"] }`, both
 *  optional, looks by name. Without a payload, or when it names no look, every look is offered. */
export function offeredStagePresets(flag: FeatureFlag | undefined): string[] {
  const config = backgroundsConfig(flagJsonPayload(flag, BACKGROUNDS_VARIANT))
  const named = (config?.available ?? []).length > 0 ? LOBBY_STAGE_PRESETS.filter((p) => config?.available?.includes(p.name)) : []
  const looks = named.length > 0 ? named : [...LOBBY_STAGE_PRESETS]
  const first = looks.findIndex((p) => p.name === config?.default)
  if (first > 0) looks.unshift(...looks.splice(first, 1))
  return looks.map((p) => p.id)
}

/** Null for a payload of another shape. A key is found by its exact name, else whatever its case,
 *  and a number or boolean where a name belongs is read as its text. */
function backgroundsConfig(payload: unknown): { default: string | null; available: string[] | null } | null {
  if (typeof payload !== 'object' || payload === null || Array.isArray(payload)) return null
  const entries = Object.entries(payload)
  const field = (name: string): unknown => (entries.find(([key]) => key === name) ?? entries.find(([key]) => key.toLowerCase() === name))?.[1]
  const fallback = field('default')
  const available = field('available')
  if (!isName(fallback) || !(available == null || (Array.isArray(available) && available.every(isName)))) return null
  return { default: fallback == null ? null : String(fallback), available: available == null ? null : available.map((name) => (name == null ? '' : String(name))) }
}

function isName(value: unknown): value is string | number | boolean | null | undefined {
  return value == null || typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean'
}
