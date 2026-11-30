import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { BevySceneContext } from './BevySceneContext';
import { createSceneBaseBridge, toSceneBase } from './scene-base-bridge';

describe('toSceneBase', () => {
  describe('when the Scene metadata has a base parcel', () => {
    it('should return it', () => {
      expect(toSceneBase({ layout: { base: { x: -21, y: -6 } } })).toEqual({ x: -21, y: -6 });
    });
  });

  describe('when there is no Scene metadata or no base parcel', () => {
    it('should return null', () => {
      expect(toSceneBase(null)).toBeNull();
      expect(toSceneBase({})).toBeNull();
      expect(toSceneBase({ layout: {} })).toBeNull();
    });
  });

  describe('when the base parcel is not a pair of numbers', () => {
    it('should return null', () => {
      expect(toSceneBase({ layout: { base: { x: NaN, y: 0 } } })).toBeNull();
    });
  });
});

describe('createSceneBaseBridge', () => {
  let ctx: BevySceneContext;
  let posted: Array<{ to?: string; msg?: { kind?: string; base?: unknown } }>;
  let onmessage: ((ev: { data: unknown }) => void) | null;
  let disconnect: () => void;

  const setLayout = async (base: { x: number; y: number }, name = 's') => {
    ctx.editorComponents.Scene.createOrReplace(ctx.engine.RootEntity, {
      name,
      description: '',
      layout: {
        base,
        parcels: [
          { x: -26, y: -6 },
          { x: -21, y: -6 },
        ],
      },
    } as never);
    await ctx.engine.update(1);
  };

  const basePosts = () => posted.filter(p => p.msg?.kind === 'set-scene-base');

  const emitEditorReady = () =>
    onmessage?.({ data: { to: 'page', msg: { kind: 'editor-ready' } } });

  beforeEach(() => {
    ctx = new BevySceneContext();
    posted = [];
    onmessage = null;
    disconnect = createSceneBaseBridge({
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
    disconnect();
    ctx.dispose();
  });

  describe('when there is no Scene metadata yet', () => {
    it('should post nothing', () => {
      expect(basePosts()).toEqual([]);
    });
  });

  describe('when the Scene metadata names a base parcel', () => {
    beforeEach(async () => {
      await setLayout({ x: -21, y: -6 });
    });

    it('should post it to the agent', () => {
      expect(basePosts()).toEqual([
        { to: 'scene', msg: { kind: 'set-scene-base', base: { x: -21, y: -6 } } },
      ]);
    });

    describe('and a Scene edit leaves the base as it was', () => {
      beforeEach(async () => {
        await setLayout({ x: -21, y: -6 }, 'renamed');
      });

      it('should not post it again', () => {
        expect(basePosts()).toHaveLength(1);
      });
    });

    describe('and the base parcel changes', () => {
      beforeEach(async () => {
        await setLayout({ x: -26, y: -6 });
      });

      it('should post the new base', () => {
        expect(basePosts().at(-1)!.msg!.base).toEqual({ x: -26, y: -6 });
      });
    });

    describe('and the agent reports editor-ready', () => {
      beforeEach(() => {
        emitEditorReady();
      });

      it('should post the unchanged base again, as a rebooted agent lost it', () => {
        expect(basePosts()).toHaveLength(2);
        expect(basePosts()[1].msg!.base).toEqual({ x: -21, y: -6 });
      });
    });
  });
});
