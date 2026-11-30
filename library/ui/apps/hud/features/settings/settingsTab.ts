// The Settings tab the page opens on: the one last picked, shared by the full page and the lobby's
// compact Settings, or the one a caller asks for (the Auto Graphics message opens Performance).
// The value is observable, so a Settings page already open follows a change made from outside it.

let lastTab: string | null = null
const listeners = new Set<() => void>()

export function getSettingsTab(): string | null {
  return lastTab
}

export function setSettingsTab(tab: string | null): void {
  if (tab === lastTab) return
  lastTab = tab
  listeners.forEach((listener) => listener())
}

/** Call `listener` after each change of the tab; returns the way to stop. */
export function subscribeSettingsTab(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}
