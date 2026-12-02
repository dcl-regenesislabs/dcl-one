/** Every look the engine has, in its order. Which of them a session offers, and which one is the
 *  default, the engine says (`lobbyStagePresets`): the `alfa-lobby-backgrounds` feature flag decides. */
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

/** The look on show: the stored choice while it is on offer, else the first one offered (the
 *  default). The stored choice is left as it is, so a look offered again later is shown again. */
export function chosenStagePreset(stored: string | null | undefined, offered: readonly string[]): string | null {
  if (stored != null && offered.includes(stored)) return stored
  return offered[0] ?? null
}
