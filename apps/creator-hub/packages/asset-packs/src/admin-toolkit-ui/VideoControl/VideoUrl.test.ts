import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Engine } from '@dcl/ecs';
import type { Entity, IEngine } from '@dcl/ecs';
import ReactEcs, { createReactBasedUiSystem } from '@dcl/react-ecs';
import { createComponents, getComponents } from '../../definitions';
import { getExplorerComponents } from '../../components';
import { state } from '../store';
import { ask, selectVideoPlayer, selectVideoSubTab } from '../actions';
import { TabType } from '../types';
import { COLORS } from '../theme';
import { VideoControl } from './index';

const mocks = vi.hoisted(() => ({
  emitSetVideo: vi.fn(),
  // What the admins put on each screen. A write to the screen's component does not change it.
  src: new Map<unknown, string>(),
}));

// The panel publishes source changes through the admin message bus, which needs the scene's comms.
// The bus also tells the panel what a screen plays: its own state, not the screen's component.
vi.mock('../admin-message-bus', () => ({
  getAdminMessageBus: () => ({
    emitSetVideo: mocks.emitSetVideo,
    src: (screen: unknown) => mocks.src.get(screen),
    source: (screen: unknown) => {
      const src = mocks.src.get(screen);
      if (!src) return undefined;
      return src.startsWith('livekit-video://') ? 'live' : 'video-url';
    },
  }),
}));
// The Cast state needs the scene's runtime; no presentation runs in these tests.
vi.mock('../cast', () => ({ castState: () => undefined }));
// The DCL Cast and Stream panels call remote services; these tests only switch to them and back.
vi.mock('./DclCast', () => ({ default: () => null }));
vi.mock('./LiveStream', () => ({ LiveStream: () => null }));

const RUNNING_URL = 'https://example.com/live/running.m3u8';
const OTHER_URL = 'https://example.com/live/other.m3u8';
const THIRD_URL = 'https://example.com/live/third.m3u8';
const STREAM = 'livekit-video://current-stream';
const PRIMARY_LABELS = ['Activate', 'Update', 'Deactivate'];

type PrimaryControl = { label: string; enabled: boolean; button: Entity };
type Frame = { primary: PrimaryControl | undefined; input: string | undefined };

// Renders the real VideoControl with the installed @dcl/react-ecs renderer on a fresh engine and
// reads back what the scene would show: the primary URL button and the URL input, frame by frame.
// `src`: what the bus keeps for the screen. `component`: what the screen's component holds when it
// is another value, as after a visitor's write before the panel opens.
function createPanel(screens: { src: string; component?: string }[]) {
  const engine: IEngine = Engine();
  createComponents(engine);
  const { AdminTools } = getComponents(engine);
  const { VideoPlayer, UiInput, UiInputResult, UiText, UiTransform } =
    getExplorerComponents(engine);
  mocks.src.clear();
  const screenEntities = screens.map(({ src, component }) => {
    const screen = engine.addEntity();
    VideoPlayer.create(screen, { src: component ?? src, playing: true });
    mocks.src.set(screen, src);
    return screen;
  });
  AdminTools.create(engine.addEntity(), {
    videoControl: {
      isEnabled: true,
      disableVideoPlayersSound: false,
      showAuthorOnVideoPlayers: false,
      linkAllVideoPlayers: false,
      videoPlayers: screenEntities.map((entity, i) => ({ entity, customName: `Screen ${i}` })),
    },
  } as never);

  // Pointer clicks reach the UI through the pointer events system; keep the callbacks so tests can
  // press a button the way the renderer would.
  const pointerDown = new Map<Entity, () => void>();
  const pointerEvents = {
    onPointerDown: ({ entity }: { entity: Entity }, cb: () => void) => pointerDown.set(entity, cb),
    removeOnPointerDown: (entity: Entity) => pointerDown.delete(entity),
    onPointerUp: () => {},
    removeOnPointerUp: () => {},
    onPointerHoverEnter: () => {},
    removeOnPointerHoverEnter: () => {},
    onPointerHoverLeave: () => {},
    removeOnPointerHoverLeave: () => {},
    onPointerDrag: () => {},
    removeOnPointerDrag: () => {},
    onPointerDragLocked: () => {},
    removeOnPointerDragLocked: () => {},
    onPointerDragEnd: () => {},
    removeOnPointerDragEnd: () => {},
  };
  const ui = createReactBasedUiSystem(engine, pointerEvents as never);
  ui.setUiRenderer(() => ReactEcs.createElement(VideoControl, { engine, state }));

  const readPrimary = (): PrimaryControl | undefined => {
    for (const [entity, text] of engine.getEntitiesWith(UiText)) {
      const label = PRIMARY_LABELS.find(l => text.value === `<b>${l}</b>`);
      if (!label) continue;
      const button = UiTransform.get(entity).parent as Entity;
      const disabled = JSON.stringify(text.color) === JSON.stringify(COLORS.textDisabled);
      return { label, enabled: !disabled, button };
    }
    return undefined;
  };
  const readInput = (): { entity: Entity; value: string | undefined } | undefined => {
    for (const [entity, input] of engine.getEntitiesWith(UiInput)) {
      return { entity, value: input.value };
    }
    return undefined;
  };

  // Recorded by a system that runs right after the UI system in the same tick, so each entry is what
  // a frame rendered before any deferred effect gets the chance to correct it.
  const frames: Frame[] = [];
  engine.addSystem(() => frames.push({ primary: readPrimary(), input: readInput()?.value }), -1);

  async function frame(): Promise<Frame> {
    await engine.update(1);
    return frames[frames.length - 1];
  }
  async function settle() {
    for (let i = 0; i < 3; i++) await frame();
    return frames[frames.length - 1];
  }
  function press(control: PrimaryControl | undefined) {
    const cb = control && pointerDown.get(control.button);
    if (!cb) throw new Error('primary URL button has no click handler');
    cb();
  }
  function type(value: string) {
    const input = readInput();
    if (!input) throw new Error('URL input is not rendered');
    // The renderer reports typed text as a UiInputResult change on the input entity.
    (
      UiInputResult as unknown as { __onChangeCallbacks: (e: Entity, v: unknown) => void }
    ).__onChangeCallbacks(input.entity, { value, isSubmit: false });
  }
  // An admin's change: the bus keeps it and writes it to the screen.
  function setSource(screenIndex: number, src: string) {
    mocks.src.set(screenEntities[screenIndex], src);
    VideoPlayer.getMutable(screenEntities[screenIndex]).src = src;
  }
  // A visitor's write reaches the screen's component only.
  function inject(screenIndex: number, src: string) {
    VideoPlayer.getMutable(screenEntities[screenIndex]).src = src;
  }

  return { engine, ui, screenEntities, frame, settle, press, type, setSource, inject };
}

function resetPanelState() {
  state.videoControl.selectedVideoPlayer = undefined;
  state.videoControl.selectedTab = undefined;
  state.videoControl.ask = undefined;
  state.videoControl.urlEdited = false;
  state.panelOpen = false;
  state.activeTab = TabType.NONE;
}
// The admin has the video section of the panel in front.
function openVideoSection() {
  state.panelOpen = true;
  state.activeTab = TabType.VIDEO_CONTROL;
}

describe('when an admin returns to the URL source of a screen', () => {
  let panel: ReturnType<typeof createPanel>;

  beforeEach(() => {
    resetPanelState();
    mocks.emitSetVideo.mockReset();
  });

  afterEach(() => {
    panel?.ui.destroy();
    resetPanelState();
  });

  describe('and the screen is already playing a video URL', () => {
    beforeEach(async () => {
      panel = createPanel([{ src: RUNNING_URL }]);
      const opened = await panel.settle();
      expect(state.videoControl.selectedTab).toBe('video-url');
      expect(opened.primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should allow deactivation after returning to URL without retyping', async () => {
      for (const otherSource of ['dcl-cast', 'live'] as const) {
        selectVideoSubTab(otherSource);
        await panel.settle();

        selectVideoSubTab('video-url');
        const reentry = await panel.frame();
        expect(reentry.input).toBe(RUNNING_URL);
        expect(reentry.primary).toMatchObject({ label: 'Deactivate', enabled: true });

        const settled = await panel.settle();
        expect(settled.input).toBe(RUNNING_URL);
        expect(settled.primary).toMatchObject({ label: 'Deactivate', enabled: true });
      }
      // Moving between sources changes nothing on the screen.
      expect(mocks.emitSetVideo).not.toHaveBeenCalled();

      const { primary } = await panel.settle();
      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledTimes(1);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: '',
        playing: true,
      });
    });

    it('should keep offering Deactivate after several round trips', async () => {
      for (let i = 0; i < 3; i++) {
        selectVideoSubTab(i % 2 ? 'live' : 'dcl-cast');
        await panel.frame();
        selectVideoSubTab('video-url');
        const reentry = await panel.frame();
        expect(reentry.primary).toMatchObject({ label: 'Deactivate', enabled: true });
      }
    });

    it('should show the new source when it changed while the URL panel was closed', async () => {
      selectVideoSubTab('dcl-cast');
      await panel.frame();
      panel.setSource(0, OTHER_URL);
      await panel.frame();

      selectVideoSubTab('video-url');
      const reentry = await panel.frame();
      expect(reentry.input).toBe(OTHER_URL);
      expect(reentry.primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should offer Update for a different URL and submit that URL', async () => {
      panel.type(OTHER_URL);
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Update', enabled: true });

      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledTimes(1);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: OTHER_URL,
        playing: true,
      });
    });

    it('should offer Deactivate again when the typed URL goes back to the running one', async () => {
      panel.type(OTHER_URL);
      await panel.settle();
      panel.type(RUNNING_URL);
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should not allow updating to something that is not a video URL', async () => {
      panel.type('not a url');
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Update', enabled: false });

      panel.press(primary);
      expect(mocks.emitSetVideo).not.toHaveBeenCalled();
    });

    it('should keep what the admin is typing across unrelated renders', async () => {
      panel.type(OTHER_URL);
      await panel.settle();
      // The screen keeps changing (volume, playback) while the admin types.
      for (let i = 0; i < 5; i++) {
        panel.setSource(0, RUNNING_URL);
        const { primary } = await panel.frame();
        expect(primary).toMatchObject({ label: 'Update', enabled: true });
      }

      const { primary } = await panel.settle();
      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: OTHER_URL,
        playing: true,
      });
    });

    it('should keep offering Deactivate when the renderer reports the text the field opened with', async () => {
      selectVideoSubTab('dcl-cast');
      await panel.settle();

      selectVideoSubTab('video-url');
      const reentry = await panel.frame();
      await panel.settle();
      // The renderer reports the field's text a few ticks after creating it. React does not write
      // a value back when it matches the last reported one, so a stale report would stick.
      panel.type(reentry.input ?? '');
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should keep the URL that the admin typed when another admin changes the screen', async () => {
      openVideoSection();
      panel.type(OTHER_URL);
      await panel.settle();
      panel.setSource(0, THIRD_URL);
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Update', enabled: true });

      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: OTHER_URL,
        playing: true,
      });
    });

    it('should show the URL that another admin puts on the screen while the admin typed nothing', async () => {
      panel.setSource(0, OTHER_URL);
      const { primary, input } = await panel.settle();
      expect(input).toBe(OTHER_URL);
      expect(primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should not take a URL that a visitor writes to the component of the screen', async () => {
      panel.inject(0, OTHER_URL);
      const { primary, input } = await panel.settle();
      expect(input).toBe(RUNNING_URL);
      expect(primary).toMatchObject({ label: 'Deactivate', enabled: true });

      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: '',
        playing: true,
      });
    });

    it('should go to the section of the source that another admin activates', async () => {
      openVideoSection();
      panel.setSource(0, STREAM);
      await panel.settle();
      expect(state.videoControl.selectedTab).toBe('live');
    });

    it('should stay on the URL section when the source ends', async () => {
      openVideoSection();
      panel.setSource(0, '');
      await panel.settle();
      expect(state.videoControl.selectedTab).toBe('video-url');
    });

    it('should stay on the URL section with the typed URL when another admin activates the stream', async () => {
      openVideoSection();
      panel.type(OTHER_URL);
      await panel.settle();
      panel.setSource(0, STREAM);
      const { primary } = await panel.settle();
      expect(state.videoControl.selectedTab).toBe('video-url');
      expect(primary).toMatchObject({ label: 'Activate', enabled: true });

      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: OTHER_URL,
        playing: true,
      });
    });
  });

  describe('and the screen has no video', () => {
    beforeEach(async () => {
      panel = createPanel([{ src: '' }]);
      await panel.settle();
      selectVideoSubTab('video-url');
    });

    it('should not take a URL that a visitor writes to the component of the screen', async () => {
      await panel.settle();
      panel.inject(0, OTHER_URL);
      await panel.frame();
      // The bus puts its own source back on the screen.
      panel.inject(0, '');
      const { primary, input } = await panel.settle();
      expect(input).toBe('');
      expect(primary).toMatchObject({ label: 'Activate', enabled: false });
    });

    it('should keep an open confirmation when another admin changes the source', async () => {
      openVideoSection();
      selectVideoSubTab('live');
      ask('revoke');
      await panel.settle();
      panel.setSource(0, RUNNING_URL);
      await panel.settle();
      expect(state.videoControl.selectedTab).toBe('live');
      expect(state.videoControl.ask).toBe('revoke');
    });

    it('should start with an empty URL and a disabled Activate', async () => {
      const reentry = await panel.frame();
      expect(reentry.input).toBe('');
      expect(reentry.primary).toMatchObject({ label: 'Activate', enabled: false });
    });

    it('should activate a typed video URL', async () => {
      await panel.settle();
      panel.type(OTHER_URL);
      const { primary } = await panel.settle();
      expect(primary).toMatchObject({ label: 'Activate', enabled: true });

      panel.press(primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[0], {
        src: OTHER_URL,
        playing: true,
      });
    });
  });

  describe('and the component of the screen holds another URL before the panel opens', () => {
    it('should show the URL of the bus in each frame from the first one', async () => {
      panel = createPanel([{ src: RUNNING_URL, component: OTHER_URL }]);
      for (let i = 0; i < 4; i++) {
        const { input } = await panel.frame();
        if (input !== undefined) expect(input).toBe(RUNNING_URL);
      }
      const settled = await panel.settle();
      expect(state.videoControl.selectedTab).toBe('video-url');
      expect(settled.input).toBe(RUNNING_URL);
      expect(settled.primary).toMatchObject({ label: 'Deactivate', enabled: true });
    });

    it('should show an empty field when the bus keeps no URL', async () => {
      panel = createPanel([{ src: '', component: OTHER_URL }]);
      await panel.settle();
      selectVideoSubTab('video-url');
      const settled = await panel.settle();
      expect(settled.input).toBe('');
      expect(settled.primary).toMatchObject({ label: 'Activate', enabled: false });
      expect(mocks.emitSetVideo).not.toHaveBeenCalled();
    });
  });

  describe('and the screen is showing a live stream', () => {
    beforeEach(async () => {
      panel = createPanel([{ src: 'livekit-video://current-stream' }]);
      await panel.settle();
      selectVideoSubTab('video-url');
    });

    it('should not put the stream address in the URL field and should offer Activate', async () => {
      const reentry = await panel.frame();
      expect(reentry.input).toBe('');
      expect(reentry.primary).toMatchObject({ label: 'Activate', enabled: false });
    });
  });

  describe('and the scene has more than one screen', () => {
    beforeEach(async () => {
      panel = createPanel([{ src: RUNNING_URL }, { src: OTHER_URL }]);
      await panel.settle();
    });

    it("should load the selected screen's URL and deactivate only that screen", async () => {
      selectVideoPlayer(1);
      await panel.frame();
      const reentry = await panel.frame();
      expect(state.videoControl.selectedTab).toBe('video-url');
      expect(reentry.input).toBe(OTHER_URL);
      expect(reentry.primary).toMatchObject({ label: 'Deactivate', enabled: true });

      panel.press(reentry.primary);
      expect(mocks.emitSetVideo).toHaveBeenCalledTimes(1);
      expect(mocks.emitSetVideo).toHaveBeenCalledWith(panel.screenEntities[1], {
        src: '',
        playing: true,
      });
    });
  });
});
