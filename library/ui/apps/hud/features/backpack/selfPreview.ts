// What the HUD says about a self-preview session: it lists unpublished or chosen items, and saves
// nothing the player changes.

import type { SelfPreviewFailure } from '@explorer-core/engine/protocol'

export interface SelfPreviewState {
  active: boolean
  failures: SelfPreviewFailure[]
}

export const SELF_PREVIEW_INACTIVE: SelfPreviewState = { active: false, failures: [] }

export const SELF_PREVIEW_NOTICE = 'You are previewing unpublished items. Changes to your avatar and profile are not saved.'

/** What an outfit save or delete says in a session that saves nothing. */
export const SELF_PREVIEW_OUTFIT_REFUSAL = 'Outfits are not saved while previewing unpublished items.'

/** The landing toast's key. */
export const SELF_PREVIEW_TOAST = 'self-preview'

const FAILURE_REASON: Record<SelfPreviewFailure['reason'], string> = {
  'no-access': 'your account has no access to it',
  'not-found': 'it was not found',
  unavailable: 'the Builder could not be reached'
}

/** The notice's second line when a builder collection could not be listed, or null when all were. */
export function failureNotice(failures: SelfPreviewFailure[]): string | null {
  if (failures.length === 0) return null
  if (failures.length > 1) return `${failures.length} collections could not be loaded.`
  return `A collection could not be loaded: ${FAILURE_REASON[failures[0].reason]}.`
}
