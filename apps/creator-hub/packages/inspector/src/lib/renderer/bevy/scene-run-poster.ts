export interface SceneRunPosterOptions {
  /** The engine iframe: Run moves the keyboard focus into it. */
  iframe: { focus(): void };
  /** True once when a Script edit landed while the scene was frozen. */
  takeDeferredReload: () => boolean;
  /** Reloads the scene to its initial state; it lands frozen. */
  reset: () => void;
  /** Re-requests the run state through the renderer, applied after a reset. */
  requestRunning: (running: boolean) => void;
  /** Tells the engine to run or freeze the scene. */
  postRunning: (running: boolean) => void;
  /** Pauses Animator clips and shows Placeholders while frozen (#1382). */
  setSceneFrozen: (frozen: boolean) => void;
}

/** What the Bevy renderer does when the editor runs or freezes the scene. */
export function createSceneRunPoster(options: SceneRunPosterOptions): (running: boolean) => void {
  return running => {
    // Run is pressed in the toolbar, which keeps the keyboard focus on the host
    // page; the player walks only with keys the engine frame receives.
    if (running) options.iframe.focus();
    // A Script edit landed in the bundle while the scene was frozen (see
    // build-reload-bridge): Play must run THAT bundle, not resume the instance
    // built before the edit. reset() reloads and lands frozen; the re-requested
    // Play is deferred by its #resetting guard and applied on reset-complete.
    if (running && options.takeDeferredReload()) {
      console.info('[bevy] reloading the scene before Play (Script edited while paused)');
      options.reset();
      options.requestRunning(true);
      return;
    }
    options.postRunning(running);
    // #1382: freezing stops the SDK7 tick but not the engine's GLTF animation
    // playback — so also pause/resume Animator clips with the run state, and
    // show editor Placeholders only while frozen.
    options.setSceneFrozen(!running);
  };
}
