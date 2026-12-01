import { renderHook, act } from '@testing-library/react';
import type { Entity, TransformType } from '@dcl/ecs';
import { Quaternion } from '@dcl/ecs-math';

import { createEmitter } from '../../../lib/utils/emitter';
import { connectReverseChannel } from '../../../lib/renderer/reverse-channel';
import type { ReverseChannelTarget } from '../../../lib/renderer/reverse-channel';
import { snapManager } from '../../../lib/babylon/decentraland/snap-manager';
import type { RendererEvents } from '../../../lib/renderer/types';
import { MIXED_VALUE } from '../../ui/utils';
import { COMMIT_TIMEOUT_MS, useTransformPreview } from './useTransformPreview';

const TRANSFORM_ID = 1;
const entity = 512 as Entity;
const other = 513 as Entity;

const transformAt = (x: number, rotation = Quaternion.Identity()): TransformType => ({
  position: { x, y: 0, z: 0 },
  rotation,
  scale: { x: 1, y: 1, z: 1 },
});

let events: ReturnType<typeof createEmitter<RendererEvents>>;
// The renderer's engine, where the reverse channel writes each gizmo commit.
let rendererStore: Map<Entity, TransformType>;
// The inspector's engine, which the panel reads. It only changes once a
// dispatched commit has gone through the data layer (`deliverCommit`).
let inspectorStore: Map<Entity, TransformType>;
let dispatch: ReturnType<typeof vi.fn>;
let disconnect: () => void;
let triggerChange: (event: any, sdk: any) => void;
let mockSdk: any;

vi.mock('../../../hooks/sdk/useSdk', () => ({ useSdk: () => mockSdk }));
vi.mock('../../../hooks/sdk/useChange', () => ({
  useChange: (callback: any) => {
    triggerChange = callback;
  },
}));

function connectRenderer(options: { gizmoDeltas?: boolean } = {}) {
  disconnect?.();
  const Transform = {
    componentId: TRANSFORM_ID,
    getOrNull: (target: Entity) => rendererStore.get(target) ?? null,
  };
  disconnect = connectReverseChannel(
    {
      engine: {},
      operations: {
        updateValue: (_component: unknown, target: Entity, value: TransformType) =>
          rendererStore.set(target, value),
        dispatch,
      },
      editorComponents: {},
      Transform,
      rendererEvents: events,
    } as unknown as ReverseChannelTarget,
    options,
  );
}

function deliverCommit(target: Entity) {
  inspectorStore.set(target, rendererStore.get(target)!);
  act(() => triggerChange({ entity: target, component: { componentId: TRANSFORM_ID } }, mockSdk));
}

function drag(target: Entity, x: number) {
  act(() =>
    events.emit('gizmoDrag', { transforms: [{ entity: target, position: { x, y: 0, z: 0 } }] }),
  );
}

function commit(target: Entity, x: number) {
  act(() =>
    events.emit('gizmoCommit', { transforms: [{ entity: target, position: { x, y: 0, z: 0 } }] }),
  );
}

function endDrag() {
  act(() => events.emit('gizmoCommitEnd', undefined));
}

describe('useTransformPreview', () => {
  beforeEach(() => {
    snapManager.setEnabled(false);
    events = createEmitter<RendererEvents>();
    rendererStore = new Map([
      [entity, transformAt(1)],
      [other, transformAt(5)],
    ]);
    inspectorStore = new Map(rendererStore);
    dispatch = vi.fn().mockResolvedValue(undefined);
    mockSdk = {
      components: {
        Transform: {
          componentId: TRANSFORM_ID,
          getOrNull: (target: Entity) => inspectorStore.get(target) ?? null,
        },
      },
      renderer: { events },
    };
    connectRenderer();
  });

  afterEach(() => {
    disconnect();
    vi.useRealTimers();
  });

  describe('when no drag is in progress', () => {
    it('should have no preview', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));

      expect(result.current.preview).toBeNull();
    });
  });

  describe('when the position gizmo reports a live drag', () => {
    it('should show the dragged position without dispatching it', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));

      drag(entity, 2.5);

      expect(result.current.preview?.position?.x).toBe('2.50');
      expect(inspectorStore.get(entity)?.position.x).toBe(1);
      expect(dispatch).not.toHaveBeenCalled();
    });

    it('should leave the rotation and scale fields to the inputs', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));

      drag(entity, 2.5);

      expect(result.current.preview?.rotation).toBeUndefined();
      expect(result.current.preview?.scale).toBeUndefined();
    });

    it('should ignore an entity outside the selection', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));

      drag(other, 9);

      expect(result.current.preview).toBeNull();
    });
  });

  describe('when a renderer commits every frame of a drag', () => {
    it('should show the committed value, which the inspector engine does not hold yet', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));
      const rotation = Quaternion.fromEulerDegrees(0, 90, 0);

      act(() => events.emit('gizmoCommit', { transforms: [{ entity, rotation }] }));

      expect(result.current.preview?.rotation?.y).toBe('90.00');
      expect(inspectorStore.get(entity)?.rotation).toEqual(Quaternion.Identity());
    });
  });

  describe('when a renderer previews in deltas and commits on release', () => {
    beforeEach(() => connectRenderer({ gizmoDeltas: true }));

    it('should keep the committed value until the inspector engine receives it', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));
      drag(entity, 2.5);

      commit(entity, 3);
      endDrag();
      expect(result.current.preview?.position?.x).toBe('3.00');

      deliverCommit(entity);
      expect(result.current.preview).toBeNull();
    });
  });

  describe('when several entities are dragged', () => {
    it('should merge their values the way the inputs do', () => {
      const { result } = renderHook(() => useTransformPreview([entity, other]));

      act(() =>
        events.emit('gizmoDrag', {
          transforms: [
            { entity, position: { x: 2, y: 3, z: 0 } },
            { entity: other, position: { x: 6, y: 3, z: 0 } },
          ],
        }),
      );

      expect(result.current.preview?.position).toEqual({ x: MIXED_VALUE, y: '3.00', z: '0.00' });
    });

    it('should keep the preview until every entity has received its commit', () => {
      const { result } = renderHook(() => useTransformPreview([entity, other]));
      act(() =>
        events.emit('gizmoCommit', {
          transforms: [
            { entity, position: { x: 2, y: 0, z: 0 } },
            { entity: other, position: { x: 6, y: 0, z: 0 } },
          ],
        }),
      );
      endDrag();

      deliverCommit(entity);
      expect(result.current.preview?.position?.x).toBe(MIXED_VALUE);

      deliverCommit(other);
      expect(result.current.preview).toBeNull();
    });
  });

  describe('when a drag ends where it started', () => {
    it('should drop the preview without waiting for a change', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));
      drag(entity, 2);
      commit(entity, 1);

      endDrag();

      expect(result.current.preview).toBeNull();
    });
  });

  describe('when the committed value never reaches the inspector', () => {
    it('should drop the preview after the commit timeout', () => {
      vi.useFakeTimers();
      const { result } = renderHook(() => useTransformPreview([entity]));
      commit(entity, 3);
      endDrag();

      act(() => vi.advanceTimersByTime(COMMIT_TIMEOUT_MS - 1));
      expect(result.current.preview?.position?.x).toBe('3.00');

      act(() => vi.advanceTimersByTime(1));
      expect(result.current.preview).toBeNull();
    });

    it('should count the timeout from the last drag end', () => {
      vi.useFakeTimers();
      const { result } = renderHook(() => useTransformPreview([entity]));
      commit(entity, 3);
      endDrag();
      act(() => vi.advanceTimersByTime(COMMIT_TIMEOUT_MS / 2));

      endDrag();
      act(() => vi.advanceTimersByTime(COMMIT_TIMEOUT_MS - 1));
      expect(result.current.preview?.position?.x).toBe('3.00');

      act(() => vi.advanceTimersByTime(1));
      expect(result.current.preview).toBeNull();
    });
  });

  describe('when the selection changes', () => {
    it('should drop the preview', () => {
      const { result, rerender } = renderHook(({ selected }) => useTransformPreview(selected), {
        initialProps: { selected: [entity] },
      });
      drag(entity, 2.5);

      rerender({ selected: [other] });

      expect(result.current.preview).toBeNull();
    });
  });

  describe('when the panel unmounts', () => {
    it('should stop listening to the renderer', () => {
      const off = vi.spyOn(events, 'off');
      const { unmount } = renderHook(() => useTransformPreview([entity]));

      unmount();

      expect(off).toHaveBeenCalledWith('previewTransforms', expect.any(Function));
      expect(off).toHaveBeenCalledWith('gizmoCommitEnd', expect.any(Function));
    });
  });

  describe('when a field takes focus', () => {
    it('should drop the preview', () => {
      const { result } = renderHook(() => useTransformPreview([entity]));
      drag(entity, 2.5);

      act(() => result.current.clearPreview());

      expect(result.current.preview).toBeNull();
    });
  });
});
