import { getSceneClient } from '.';

/** A drag edits the scene every frame; the host only needs to hear that edits are still coming. */
export const SCENE_EDIT_NOTIFY_INTERVAL_MS = 250;

let lastNotifiedAt = -Infinity;

/**
 * Tells the host the user changed the scene, so its title bar shows "Saving..." until the
 * data layer's write reaches the disk. Without a host (the standalone inspector) it does
 * nothing.
 */
export function notifySceneEdited(now = Date.now()): void {
  if (now - lastNotifiedAt < SCENE_EDIT_NOTIFY_INTERVAL_MS) return;
  const client = getSceneClient();
  if (!client) return;
  lastNotifiedAt = now;
  client.notifySceneEdited().catch(() => {
    // An older host lacks notify_scene_edited; it shows no save status.
  });
}

export function resetSceneEditNotifier(): void {
  lastNotifiedAt = -Infinity;
}
