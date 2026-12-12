// The launch values the gate no longer asks about (lib/launchAllowed.ts), for Settings to list.
import { useSyncExternalStore } from 'react'
import { allowedLaunchValues, subscribeAllowedLaunchValues, type AllowedLaunchValue } from '@explorer-core/lib/launchAllowed'

export function useAllowedLaunchValues(): readonly AllowedLaunchValue[] {
  return useSyncExternalStore(subscribeAllowedLaunchValues, allowedLaunchValues)
}
