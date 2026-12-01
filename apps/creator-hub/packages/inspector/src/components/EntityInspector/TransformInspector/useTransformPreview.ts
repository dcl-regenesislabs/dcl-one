import { useCallback, useEffect, useRef, useState } from 'react';
import type { Entity, TransformType } from '@dcl/ecs';

import { mergeComponentValues } from '../../../hooks/sdk/useComponentInput';
import { useChange } from '../../../hooks/sdk/useChange';
import { useSdk } from '../../../hooks/sdk/useSdk';
import type { SdkComponents } from '../../../lib/sdk/components';
import type { RendererEvents } from '../../../lib/renderer/types';
import { fromTransform } from './utils';
import type { TransformInput } from './types';

/** The parts of the Transform a drag changed, as input values. */
export type TransformPreview = Partial<TransformInput>;

// How long the preview waits, after a drag ends, for the committed Transform to
// reach the inspector before it gives up and shows the stored value again.
export const COMMIT_TIMEOUT_MS = 1000;

const PARTS = ['position', 'rotation', 'scale'] as const;

type Live = Map<Entity, TransformType>;
type Part = (typeof PARTS)[number];

// A part counts as changed when the value it shows would change.
function changedParts(stored: TransformType | null, value: TransformType): Part[] {
  const before = stored ? fromTransform(stored) : null;
  const after = fromTransform(value);
  return PARTS.filter(part => JSON.stringify(before?.[part]) !== JSON.stringify(after[part]));
}

function buildPreview(
  entities: Entity[],
  live: Live,
  Transform: SdkComponents['Transform'],
): TransformPreview | null {
  const values: TransformType[] = [];
  const changed = new Set<Part>();
  for (const entity of entities) {
    const stored = Transform.getOrNull(entity) as TransformType | null;
    const value = live.get(entity) ?? stored;
    if (!value) continue;
    values.push(value);
    if (value !== stored) for (const part of changedParts(stored, value)) changed.add(part);
  }
  if (values.length === 0) return null;
  const merged = mergeComponentValues(values, fromTransform);
  const preview: TransformPreview = {};
  for (const part of changed) preview[part] = merged[part];
  return preview;
}

/**
 * The Transform values of a gizmo drag in progress, for display only.
 *
 * A drag reaches the inspector's engine once, when it ends: that single dispatch
 * is what saves the scene and reloads a running preview. Until then the reverse
 * channel reports every merged and snapped drag value as `previewTransforms`,
 * under any renderer, and this hook turns those reports into input values
 * without writing anything.
 *
 * Only the parts the drag changed are returned, so a field the drag leaves alone
 * keeps what it shows: a typed rotation of 180/0/0 is not rewritten as its
 * equivalent 0/180/180 while the item is moved.
 *
 * Each entity is released when its committed Transform reaches the inspector,
 * the whole preview once none is left. A drag whose end changes nothing is
 * released at once, and one whose commit never arrives after COMMIT_TIMEOUT_MS.
 *
 * Call it after the hook that owns the inputs: the preview is released by an
 * effect, which has to run after that hook's own engine→inputs effect so the
 * committed value is on screen before the preview goes away.
 */
export function useTransformPreview(entities: Entity[]) {
  const sdk = useSdk();
  const [preview, setPreview] = useState<TransformPreview | null>(null);
  const [released, setReleased] = useState(0);
  const live = useRef<Live>(new Map());
  const timeout = useRef<ReturnType<typeof setTimeout>>();
  const entitiesKey = entities.join(',');

  const clearPreview = useCallback(() => {
    clearTimeout(timeout.current);
    live.current.clear();
    setPreview(null);
  }, []);

  const release = useCallback(() => {
    clearTimeout(timeout.current);
    setReleased(count => count + 1);
  }, []);

  useEffect(() => {
    if (!sdk) return;
    const { Transform } = sdk.components;
    const events = sdk.renderer.events;

    const onPreview = ({ transforms }: RendererEvents['previewTransforms']) => {
      const selected = transforms.filter(transform => entities.includes(transform.entity));
      if (selected.length === 0) return;
      clearTimeout(timeout.current);
      for (const transform of selected) live.current.set(transform.entity, transform);
      setPreview(buildPreview(entities, live.current, Transform));
    };
    const onCommitEnd = () => {
      if (live.current.size === 0) return;
      for (const [entity, value] of [...live.current]) {
        const stored = Transform.getOrNull(entity) as TransformType | null;
        if (stored && changedParts(stored, value).length === 0) live.current.delete(entity);
      }
      clearTimeout(timeout.current);
      if (live.current.size === 0) release();
      else timeout.current = setTimeout(release, COMMIT_TIMEOUT_MS);
    };

    events.on('previewTransforms', onPreview);
    events.on('gizmoCommitEnd', onCommitEnd);
    return () => {
      events.off('previewTransforms', onPreview);
      events.off('gizmoCommitEnd', onCommitEnd);
      clearPreview();
    };
  }, [sdk, entitiesKey]);

  useChange(
    (event, { components }) => {
      if (event.component?.componentId !== components.Transform.componentId) return;
      if (!live.current.delete(event.entity)) return;
      if (live.current.size === 0) release();
      else setPreview(buildPreview(entities, live.current, components.Transform));
    },
    [entitiesKey],
  );

  useEffect(() => {
    if (released > 0) clearPreview();
  }, [released]);

  return { preview, clearPreview };
}
