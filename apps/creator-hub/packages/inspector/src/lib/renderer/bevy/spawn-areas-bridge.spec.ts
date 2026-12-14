import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { BevySceneContext } from './BevySceneContext';
import { createSpawnAreasBridge, toSpawnAreas } from './spawn-areas-bridge';
import type { SpawnAreasBridge } from './spawn-areas-bridge';

/**
 * toSpawnAreas maps the Scene metadata's spawn points to drawable boxes: each
 * axis is a single value (a point → 0 half-extent) or a range (an area → half the
 * span), centered at the midpoint. Multiple points → multiple areas (#1374).
 */
describe('toSpawnAreas', () => {
  it('returns [] for no spawn points', () => {
    expect(toSpawnAreas(undefined)).toEqual([]);
    expect(toSpawnAreas([])).toEqual([]);
  });

  it('maps a single-value (point) spawn to a zero-extent box at its position', () => {
    const areas = toSpawnAreas([
      {
        name: 'p',
        default: true,
        position: {
          x: { $case: 'single', value: 8 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 12 },
        },
      },
    ]);
    expect(areas).toEqual([
      {
        center: { x: 8, y: 0, z: 12 },
        halfExtents: { x: 0, z: 0 },
        isDefault: true,
        index: 0,
        facingY: 0,
      },
    ]);
  });

  it('maps a ranged spawn to a box centered at the midpoint with half-span extents', () => {
    const areas = toSpawnAreas([
      {
        name: 'area',
        position: {
          x: { $case: 'range', value: [4, 12] }, // center 8, half-extent 4
          y: { $case: 'single', value: 0 },
          z: { $case: 'range', value: [10, 14] }, // center 12, half-extent 2
        },
      },
    ]);
    expect(areas).toEqual([
      {
        center: { x: 8, y: 0, z: 12 },
        halfExtents: { x: 4, z: 2 },
        isDefault: false,
        index: 0,
        facingY: 0,
      },
    ]);
  });

  it('maps multiple spawn points to multiple areas', () => {
    const areas = toSpawnAreas([
      {
        name: 'a',
        default: true,
        position: {
          x: { $case: 'single', value: 2 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 2 },
        },
      },
      {
        name: 'b',
        position: {
          x: { $case: 'range', value: [0, 16] },
          y: { $case: 'single', value: 0 },
          z: { $case: 'range', value: [0, 16] },
        },
      },
    ]);
    expect(areas).toHaveLength(2);
    expect(areas[0].isDefault).toBe(true);
    expect(areas[1]).toEqual({
      center: { x: 8, y: 0, z: 8 },
      halfExtents: { x: 8, z: 8 },
      isDefault: false,
      index: 1,
      facingY: 0,
    });
  });

  it('treats a one-element range as a point (no extent)', () => {
    const areas = toSpawnAreas([
      {
        name: 'p',
        position: {
          x: { $case: 'range', value: [5] },
          y: { $case: 'single', value: 0 },
          z: { $case: 'range', value: [7] },
        },
      },
    ]);
    expect(areas[0].center).toEqual({ x: 5, y: 0, z: 7 });
    expect(areas[0].halfExtents).toEqual({ x: 0, z: 0 });
  });

  it('carries the camera target + a facing rotation toward it (#3/#4)', () => {
    const areas = toSpawnAreas([
      {
        name: 'p',
        default: true,
        position: {
          x: { $case: 'single', value: 4 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 4 },
        },
        cameraTarget: { x: 4, y: 1, z: 8 }, // due +Z from the spawn → facing 0
      },
    ]);
    expect(areas[0].cameraTarget).toEqual({ x: 4, y: 1, z: 8 });
    // atan2(dx=0, dz=4) = 0 (facing +Z).
    expect(areas[0].facingY).toBeCloseTo(0);
  });

  it('faces +X when the camera target is due east', () => {
    const areas = toSpawnAreas([
      {
        name: 'p',
        position: {
          x: { $case: 'single', value: 4 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 4 },
        },
        cameraTarget: { x: 8, y: 1, z: 4 }, // due +X → atan2(4, 0) = π/2
      },
    ]);
    expect(areas[0].facingY).toBeCloseTo(Math.PI / 2);
  });
});

describe('createSpawnAreasBridge', () => {
  let ctx: BevySceneContext;
  let posted: Array<{ to?: string; msg?: { kind?: string; areas?: unknown; shown?: boolean } }>;
  let onmessage: ((ev: { data: unknown }) => void) | null;
  let bridge: SpawnAreasBridge;

  const setSpawnPoints = async (spawnPoints: unknown[]) => {
    ctx.editorComponents.Scene.createOrReplace(ctx.engine.RootEntity, {
      name: 's',
      description: '',
      layout: { base: { x: 0, y: 0 }, parcels: [{ x: 0, y: 0 }] },
      spawnPoints,
    } as never);
    await ctx.engine.update(1);
  };

  const emitEditorReady = () =>
    onmessage?.({ data: { to: 'page', msg: { kind: 'editor-ready' } } });

  const point = (v: number) => ({
    x: { $case: 'single', value: v },
    y: { $case: 'single', value: 0 },
    z: { $case: 'single', value: v },
  });

  const lastAreas = () => {
    const areaPosts = posted.filter(p => p.msg?.kind === 'set-spawn-areas');
    return areaPosts[areaPosts.length - 1].msg!.areas as Array<{
      index: number;
      facingY?: number;
      cameraTarget?: unknown;
    }>;
  };

  beforeEach(() => {
    ctx = new BevySceneContext();
    posted = [];
    onmessage = null;
    bridge = createSpawnAreasBridge({
      context: ctx,
      channel: {
        postMessage: m => posted.push(m as never),
        set onmessage(fn: ((ev: { data: unknown }) => void) | null) {
          onmessage = fn;
        },
        get onmessage() {
          return onmessage;
        },
        close: () => {},
      },
    });
  });

  afterEach(() => {
    bridge.disconnect();
    ctx.dispose();
  });

  it('should post the spawn areas when the Scene spawn points change', async () => {
    await setSpawnPoints([
      {
        name: 'p',
        default: true,
        position: {
          x: { $case: 'single', value: 8 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 8 },
        },
      },
    ]);
    const areaPosts = posted.filter(p => p.msg?.kind === 'set-spawn-areas');
    expect(areaPosts.length).toBeGreaterThanOrEqual(1);
    const last = areaPosts[areaPosts.length - 1];
    expect(last.to).toBe('scene');
    expect(Array.isArray(last.msg!.areas)).toBe(true);
    expect((last.msg!.areas as unknown[]).length).toBe(1);
  });

  it('should omit hidden spawn points and re-post when visibility changes', async () => {
    const hidden = new Set<string>();
    let notify: (() => void) | undefined;
    bridge.disconnect(); // rebuild the bridge with a visibility source
    bridge = createSpawnAreasBridge({
      context: ctx,
      visibility: {
        isHidden: name => hidden.has(name),
        onChange: cb => {
          notify = cb;
          return () => {
            notify = undefined;
          };
        },
      },
      channel: {
        postMessage: m => posted.push(m as never),
        set onmessage(fn: ((ev: { data: unknown }) => void) | null) {
          onmessage = fn;
        },
        get onmessage() {
          return onmessage;
        },
        close: () => {},
      },
    });

    await setSpawnPoints([
      {
        name: 'a',
        position: {
          x: { $case: 'single', value: 1 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 1 },
        },
      },
      {
        name: 'b',
        position: {
          x: { $case: 'single', value: 2 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 2 },
        },
      },
    ]);
    expect(lastAreas().length).toBe(2); // both shown

    hidden.add('b');
    notify?.(); // eye toggle hid 'b'
    expect(lastAreas().length).toBe(1); // only 'a' remains
  });

  it("should keep each area's metadata index when an earlier spawn point is hidden", async () => {
    bridge.disconnect();
    bridge = createSpawnAreasBridge({
      context: ctx,
      visibility: { isHidden: name => name === 'a', onChange: () => () => {} },
      channel: {
        postMessage: m => posted.push(m as never),
        onmessage: null,
        close: () => {},
      },
    });
    await setSpawnPoints([
      { name: 'a', position: point(1) },
      { name: 'b', position: point(2) },
    ]);
    expect(lastAreas().map(a => a.index)).toEqual([1]);
  });

  describe('camera targets', () => {
    let selectedIndex: number | null;
    let notifySelection: (() => void) | undefined;

    beforeEach(async () => {
      selectedIndex = null;
      bridge.disconnect();
      bridge = createSpawnAreasBridge({
        context: ctx,
        selection: {
          getSelectedIndex: () => selectedIndex,
          onChange: cb => {
            notifySelection = cb;
            return () => {
              notifySelection = undefined;
            };
          },
        },
        channel: {
          postMessage: m => posted.push(m as never),
          onmessage: null,
          close: () => {},
        },
      });
      await setSpawnPoints([
        { name: 'a', position: point(1), cameraTarget: { x: 1, y: 1, z: 5 } },
        { name: 'b', position: point(2), cameraTarget: { x: 2, y: 1, z: 6 } },
      ]);
    });

    const selectPlayer = async () => {
      ctx.editorComponents.Selection.createOrReplace(ctx.engine.PlayerEntity, { gizmo: 0 });
      await ctx.engine.update(1);
    };

    it('should draw no camera target while no spawn point is selected', async () => {
      await selectPlayer();
      expect(lastAreas().map(a => a.cameraTarget)).toEqual([undefined, undefined]);
    });

    it("should draw only the selected spawn point's camera target", async () => {
      await selectPlayer();
      selectedIndex = 1;
      notifySelection?.();
      expect(lastAreas().map(a => a.cameraTarget)).toEqual([undefined, { x: 2, y: 1, z: 6 }]);
    });

    it('should hide the camera target once another entity is selected', async () => {
      selectedIndex = 1;
      await selectPlayer();
      expect(lastAreas()[1].cameraTarget).toEqual({ x: 2, y: 1, z: 6 });

      ctx.editorComponents.Selection.deleteFrom(ctx.engine.PlayerEntity);
      await ctx.engine.update(1);
      expect(lastAreas()[1].cameraTarget).toBeUndefined();
    });

    it('should keep the avatar facing its camera target while the target is hidden', () => {
      expect(lastAreas()[0].facingY).toBeCloseTo(0);
    });
  });

  describe('while the scene is not stopped', () => {
    let shown: boolean;

    beforeEach(async () => {
      shown = true;
      bridge.disconnect();
      bridge = createSpawnAreasBridge({
        context: ctx,
        isShown: () => shown,
        channel: { postMessage: m => posted.push(m as never), onmessage: null, close: () => {} },
      });
      await setSpawnPoints([{ name: 'a', default: true, position: point(3) }]);
    });

    const lastPost = () => posted.filter(p => p.msg?.kind === 'set-spawn-areas').at(-1)!.msg!;

    it('should post shown:false on refresh, still with the areas for the Stop teleport', () => {
      expect(lastPost().shown).toBe(true);
      shown = false; // Play
      bridge.refresh();
      expect(lastPost().shown).toBe(false);
      expect(lastPost().areas).toHaveLength(1);
    });

    it('should post shown:true again once the scene is stopped', () => {
      shown = false;
      bridge.refresh();
      shown = true; // Stop
      bridge.refresh();
      expect(lastPost().shown).toBe(true);
    });

    it('should not post a refresh that changes nothing', () => {
      const before = posted.length;
      bridge.refresh();
      expect(posted).toHaveLength(before);
    });

    it('should not post after disconnect', () => {
      bridge.disconnect();
      const before = posted.length;
      shown = false;
      bridge.refresh();
      expect(posted).toHaveLength(before);
    });
  });

  it('should RE-post (forced) on editor-ready even if the set is unchanged', async () => {
    await setSpawnPoints([
      {
        name: 'p',
        position: {
          x: { $case: 'single', value: 1 },
          y: { $case: 'single', value: 0 },
          z: { $case: 'single', value: 1 },
        },
      },
    ]);
    const before = posted.filter(p => p.msg?.kind === 'set-spawn-areas').length;
    emitEditorReady(); // agent (re)booted — needs the areas resent
    const after = posted.filter(p => p.msg?.kind === 'set-spawn-areas').length;
    expect(after).toBe(before + 1);
  });
});
