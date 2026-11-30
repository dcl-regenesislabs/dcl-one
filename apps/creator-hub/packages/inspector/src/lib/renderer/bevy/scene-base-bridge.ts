import type { Entity } from '@dcl/ecs';

import { EDITOR_BUS_CHANNEL } from '@dcl/inspector-bevy-protocol';
import type { AgentToPage, BusEnvelope, PageToScene } from '@dcl/inspector-bevy-protocol';
import { resolveActiveSceneComponent } from '../../sdk/components/scene-metadata-version';
import { VERSIONS_REGISTRY } from '../../sdk/components/versioning/registry';
import type { BevySceneContext } from './BevySceneContext';

/**
 * Tell the Bevy editor agent the inspected scene's base parcel.
 *
 * Every scene-local position the inspector sends the agent (selected entities,
 * spawn points and their camera targets, broken-asset markers, focus targets) is
 * relative to the base parcel, as the engine places the scene and as the Explorer
 * reads `spawnPoints`. The engine's live scene info lists the parcels but not the
 * base, so without this the agent fell back to the parcels' south-west corner and
 * drew everything offset by `(base - south-west corner) × 16 m` whenever the base
 * is another parcel. A spawn point dragged onto a spot in the viewport was then
 * saved that far from where players spawn.
 */

type Coords = { x: number; y: number };

interface LayoutSceneComponent {
  getOrNull(entity: Entity): { layout?: { base?: Coords } } | null;
}

interface Channel {
  postMessage(msg: unknown): void;
  onmessage: ((ev: { data: unknown }) => void) | null;
  close(): void;
}

export interface SceneBaseBridgeOptions {
  context: Pick<BevySceneContext, 'onChange' | 'engine'>;
  /** Test seam: the channel to post on. Defaults to a real BroadcastChannel. */
  channel?: Channel;
}

/** The base parcel of the Scene metadata, or null when it has none yet. */
export function toSceneBase(value: { layout?: { base?: Coords } } | null): Coords | null {
  const base = value?.layout?.base;
  if (!base || !Number.isFinite(base.x) || !Number.isFinite(base.y)) return null;
  return { x: base.x, y: base.y };
}

export function createSceneBaseBridge(options: SceneBaseBridgeOptions): () => void {
  const { context } = options;
  const channel = options.channel ?? (new BroadcastChannel(EDITOR_BUS_CHANNEL) as Channel);
  const RootEntity = context.engine.RootEntity;
  // The SceneMetadata version the data layer uses, as the spawn-areas bridge reads it.
  const activeScene = () =>
    resolveActiveSceneComponent(context.engine) as unknown as LayoutSceneComponent;
  const sceneComponentIds = new Set(
    (VERSIONS_REGISTRY['inspector::SceneMetadata'] ?? [])
      .map(v => context.engine.getComponentOrNull(v.versionName)?.componentId)
      .filter((id): id is number => id !== undefined),
  );

  let lastPosted: string | undefined;

  const post = (force = false) => {
    const base = toSceneBase(activeScene().getOrNull(RootEntity));
    if (!base) return;
    const msg: PageToScene = { kind: 'set-scene-base', base };
    const serialized = JSON.stringify(msg);
    // A forced post answers an agent (re)boot, which lost the base it had.
    if (!force && serialized === lastPosted) return;
    lastPosted = serialized;
    const envelope: BusEnvelope = { to: 'scene', msg };
    channel.postMessage(envelope);
  };

  const off = context.onChange((_entity, _op, component) => {
    if (!component || !sceneComponentIds.has(component.componentId)) return;
    post();
  });

  channel.onmessage = ({ data }: { data: unknown }) => {
    if (!data || typeof data !== 'object') return;
    const env = data as Partial<BusEnvelope>;
    if (env.to !== 'page' || !env.msg || typeof env.msg !== 'object') return;
    if ((env.msg as AgentToPage).kind === 'editor-ready') post(true);
  };

  post();

  return () => {
    channel.onmessage = null;
    off();
    channel.close();
  };
}
