import { EDITOR_BUS_CHANNEL } from '@dcl/inspector-bevy-protocol';
import type { AgentToPage, BusEnvelope, PageToScene } from '@dcl/inspector-bevy-protocol';

/**
 * Scene run/freeze bridge. Posts `set-scene-frozen` to the editor-agent scene:
 * the agent runs the engine's `/freeze_scene` / `/unfreeze_scene` console command
 * on the pinned inspection scene. Frozen = the scene's SDK7 code stops ticking
 * (static subject to edit); running = it ticks live. The inspector owns the
 * intended state; the agent enacts it. One reverse message: `reset-complete`,
 * which the agent posts once a Stop/reset has re-pinned + re-frozen the reloaded
 * scene (see onResetComplete). Mirrors the camera bridge.
 */

interface Channel {
  postMessage(msg: unknown): void;
  onmessage?: ((ev: { data: unknown }) => void) | null;
  close(): void;
}

export interface SceneRunBridge {
  /** Run the scene live (true) or freeze it to a static subject (false). */
  setRunning(running: boolean): void;
  /** The last requested run state (defaults to frozen — the editor boots static).
   * Used to RE-assert freeze/run after a scene reload, which drops the freeze the
   * agent applied to the previous scene instance. */
  isRunning(): boolean;
  /** True while the scene is frozen at its initial state: since it loaded or was
   * stopped, before any Play. A Pause keeps the scene as it was when paused, so it
   * is frozen but not stopped. Starts true (the editor opens the scene stopped). */
  isStopped(): boolean;
  /** Called after `isStopped()` changes. */
  onStoppedChange(cb: (stopped: boolean) => void): () => void;
  /** The engine restarted the scene from its initial state outside a Stop (a
   * reboot for a parcel-layout change): unless it is running, it is stopped again. */
  markRestarted(): void;
  /** A Play is waiting for the reset to complete: the reloaded scene runs at once,
   * so it is not stopped (it shows no editor placeholders or lighting meanwhile). */
  markRunPending(): void;
  /** Stop/reset (#1376): ask the agent to restart the inspected scene to its
   * initial state (via the engine's scene-scoped `reload`). Fast — no engine
   * reboot. The caller re-asserts freeze afterwards. `paused`: land paused, not
   * stopped. Returns the reset's id, which `onResetComplete` reports back. */
  reset(options?: { paused?: boolean }): number;
  /** Hot-reload: restart the scene as `reset` does, keeping the player where it is.
   * Takes `paused` and returns an id from the same sequence as `reset`. */
  reload(options?: { paused?: boolean }): number;
  disconnect(): void;
}

/** The agent's answer to a reset: `id` is the one `reset` returned (absent from an
 * agent that predates it), `reloaded` false when the agent did not reload the scene. */
export interface ResetResult {
  ok: boolean;
  id?: number;
  reloaded: boolean;
}

export interface SceneRunBridgeOptions {
  /**
   * Called when the agent finishes a Stop/reset (`reset-complete`): the reloaded
   * scene is re-pinned + re-frozen (`ok:true`) or the agent gave up (`ok:false`).
   * The host uses this to re-enable Play (#1420) and replay editor overrides +
   * animation pause (#1421) exactly when the scene is ready.
   */
  onResetComplete?: (result: ResetResult) => void;
  /**
   * Called when the agent reports a runtime error in the inspected scene
   * (`scene-error`): a throw in main() or a system (#1448). The host notifies the
   * user and stops the scene.
   */
  onSceneError?: (message: string) => void;
  /** Test seam: the channel to post on. Defaults to a real BroadcastChannel. */
  channel?: Channel;
}

export function createSceneRunBridge(options: SceneRunBridgeOptions = {}): SceneRunBridge {
  const channel = options.channel ?? (new BroadcastChannel(EDITOR_BUS_CHANNEL) as Channel);

  // The editor boots frozen (the agent freezes on boot); track the last intent so
  // it can be re-asserted after a scene reload.
  let running = false;
  let stopped = true;
  const stoppedHandlers = new Set<(stopped: boolean) => void>();
  const setStopped = (next: boolean): void => {
    if (next === stopped) return;
    stopped = next;
    for (const cb of [...stoppedHandlers]) cb(next);
  };

  if (options.onResetComplete || options.onSceneError) {
    channel.onmessage = ({ data }: { data: unknown }) => {
      if (!data || typeof data !== 'object') return;
      const env = data as Partial<BusEnvelope>;
      if (env.to !== 'page' || !env.msg || typeof env.msg !== 'object') return;
      const msg = env.msg as AgentToPage;
      if (msg.kind === 'reset-complete') {
        options.onResetComplete?.({ ok: msg.ok, id: msg.id, reloaded: msg.reloaded !== false });
      } else if (msg.kind === 'scene-error') {
        options.onSceneError?.(msg.message);
      }
    };
  }

  const setRunning = (next: boolean): void => {
    running = next;
    const msg: PageToScene = { kind: 'set-scene-frozen', frozen: !next };
    const envelope: BusEnvelope = { to: 'scene', msg };
    channel.postMessage(envelope);
    if (next) setStopped(false);
  };

  let lastResetId = 0;
  const restart = (
    kind: 'reset-scene' | 'reload-scene',
    options: { paused?: boolean } = {},
  ): number => {
    const id = ++lastResetId;
    const msg: PageToScene = options.paused ? { kind, id, paused: true } : { kind, id };
    const envelope: BusEnvelope = { to: 'scene', msg };
    channel.postMessage(envelope);
    if (!options.paused) setStopped(true);
    return id;
  };

  return {
    setRunning,
    isRunning: () => running,
    isStopped: () => stopped,
    onStoppedChange: cb => {
      stoppedHandlers.add(cb);
      return () => stoppedHandlers.delete(cb);
    },
    markRestarted: () => {
      if (!running) setStopped(true);
    },
    markRunPending: () => setStopped(false),
    reset: options => restart('reset-scene', options),
    reload: options => restart('reload-scene', options),
    disconnect: () => {
      stoppedHandlers.clear();
      if (channel.onmessage) channel.onmessage = null;
      channel.close();
    },
  };
}
