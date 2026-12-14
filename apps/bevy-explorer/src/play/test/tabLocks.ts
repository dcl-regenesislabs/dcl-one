import type { ShellShopServices } from '../shell/shop/purchase'

/**
 * One browser's operation locks, shared by its tabs as navigator.locks is: a lock one tab holds is refused to another, or
 * (`wait`) granted once that tab lets it go.
 */
export function sharedClaims(): ShellShopServices['claim'] {
  const held = new Set<string>()
  const queued = new Map<string, (() => void)[]>()
  return async (id, wait) => {
    while (held.has(id)) {
      if (!wait) return null
      await new Promise<void>((r) => queued.set(id, [...(queued.get(id) ?? []), r]))
    }
    held.add(id)
    return () => {
      held.delete(id)
      const waiting = queued.get(id) ?? []
      queued.delete(id)
      waiting.forEach((r) => r())
    }
  }
}
