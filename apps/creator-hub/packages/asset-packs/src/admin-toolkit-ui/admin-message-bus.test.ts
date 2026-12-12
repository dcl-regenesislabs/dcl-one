import { beforeEach, describe, expect, it, vi } from 'vitest';
import { Engine } from '@dcl/ecs';
import { ReadWriteByteBuffer } from '@dcl/ecs/dist/serialization/ByteBuffer';
import type { Entity, PBVideoPlayer } from '@dcl/ecs';
import { createComponents, getComponents } from '../definitions';
import { getExplorerComponents } from '../components';
import { initAdminMessageBus, readDefaultVideoSources } from './admin-message-bus';
import { createVideoPlayerControls } from './VideoControl/utils';
import type { SceneScreenStore, StoredScreen } from './scene-screens';

const comms = vi.hoisted(() => ({
  handlers: new Map<string, (payload: unknown, sender: string) => void>(),
  send: vi.fn(async (_request: { message: string }) => ({})),
}));
vi.mock('@dcl/sdk/message-bus', () => ({
  MessageBus: class {
    on(type: string, handler: (payload: unknown, sender: string) => void) {
      comms.handlers.set(type, handler);
    }
  },
}));
vi.mock('~system/CommunicationsController', () => ({ send: comms.send }));
vi.mock('./fetch-utils', () => ({ isPreview: () => false }));
vi.mock('./VideoControl/index', () => ({ DEFAULT_VOLUME: 1 }));

function setup(
  playing = true,
  options: {
    position?: number;
    secondScreen?: boolean;
    // '' = a screen with no default URL.
    defaultURL?: string;
    // Runs after the panel read the default URLs and before the bus starts: the admin list loads.
    beforeBus?: (write: (src: string) => void) => void;
    // The server's copy of the screens.
    store?: SceneScreenStore;
  } = {},
) {
  const engine = Engine();
  createComponents(engine);
  const { VideoPlayer } = getExplorerComponents(engine);
  const { AdminTools, VideoScreen } = getComponents(engine);
  const screen = engine.addEntity();
  VideoPlayer.create(screen, {
    src: 'video.mp4',
    playing,
    volume: 0.5,
    position: options.position ?? 0,
  });
  // A screen from the editor has its deploy-time URL in `VideoScreen.defaultURL` too.
  const defaultURL = options.defaultURL ?? 'video.mp4';
  if (defaultURL) VideoScreen.create(screen, { ...VideoScreen.schema.create(), defaultURL });
  const other = options.secondScreen ? engine.addEntity() : undefined;
  if (other !== undefined) {
    VideoPlayer.create(other, { src: 'other.mp4', playing: true });
    VideoScreen.create(other, { ...VideoScreen.schema.create(), defaultURL: 'other.mp4' });
  }
  const admin = engine.addEntity();
  const config = AdminTools.schema.create();
  config.videoControl.isEnabled = true;
  config.videoControl.disableVideoPlayersSound = false;
  config.videoControl.videoPlayers = [{ entity: screen, customName: 'Screen' }];
  if (other !== undefined) {
    config.videoControl.videoPlayers.push({ entity: other, customName: 'Other screen' });
  }
  AdminTools.create(admin, config);
  const defaults = readDefaultVideoSources(engine);
  options.beforeBus?.(src => (VideoPlayer.getMutable(screen).src = src));
  const bus = initAdminMessageBus(
    engine,
    [{ address: 'admin' } as never],
    admin,
    undefined,
    undefined,
    defaults,
    options.store,
  );
  const controls = createVideoPlayerControls(screen, engine);
  // Read component updates through a real SDK transport: identical serialized requests are dropped.
  const sent: Partial<PBVideoPlayer>[] = [];
  engine.addTransport({
    filter: message =>
      'componentId' in message &&
      message.componentId === VideoPlayer.componentId &&
      message.entityId === screen,
    send: async message => {
      const bytes = message as Uint8Array;
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      for (let offset = 0; offset < bytes.length; ) {
        const length = view.getUint32(offset, true);
        if (view.getUint32(offset + 4, true) === 1) {
          sent.push(
            VideoPlayer.schema.deserialize(
              new ReadWriteByteBuffer(bytes.subarray(offset + 24, offset + length)),
            ),
          );
        }
        offset += length;
      }
    },
  });
  const tick = (dt = 0.1) => engine.update(dt);
  return { engine, screen, other, bus, controls, VideoPlayer, sent, tick };
}

beforeEach(() => {
  comms.handlers.clear();
  comms.send.mockClear();
});

describe('Toolkit Restart with the published SDK', () => {
  for (const action of ['pause', 'play', 'volume', 'loop'] as const) {
    it(`preserves an authored start position on the first ${action} command`, async () => {
      const p = setup(true, { position: 30 });
      await p.tick();
      if (action === 'volume') p.controls.setVolumeExact(0.7);
      else if (action === 'loop') p.controls.setLoop(true);
      else p.controls[action]();
      await p.tick();
      expect(p.VideoPlayer.get(p.screen).position).toBe(30);
      expect(p.sent[p.sent.length - 1].position).toBe(30);
    });
  }

  it('preserves a scene position that replaces the Toolkit Restart position', async () => {
    const p = setup();
    p.controls.restart();
    await p.tick();
    await p.tick(0.2);
    p.VideoPlayer.getMutable(p.screen).position = 45;
    p.controls.pause();
    await p.tick();
    expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: false, position: 45 });
  });

  it('preserves an explicit seek on subsequent settings commands', async () => {
    const p = setup();
    p.bus.emitSetVideo(p.screen, { position: 12 });
    await p.tick();
    p.controls.setVolumeExact(0.7);
    await p.tick();
    expect(p.sent[p.sent.length - 1].position).toBe(12);
    expect(p.sent[p.sent.length - 1].volume).toBeCloseTo(0.7);
  });

  for (const playing of [true, false]) {
    it(`serializes pause/-1 before play/0 on every Restart (initial playing=${playing})`, async () => {
      const p = setup(playing);
      await p.tick();
      for (let i = 0; i < 3; i++) {
        p.controls.restart();
        await p.tick(10); // A stalled first update still cannot consume both phases.
        expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: false, position: -1 });
        await p.tick();
        expect(p.VideoPlayer.get(p.screen).playing).toBe(false);
        await p.tick();
        expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: true, position: 0 });
      }
    });
  }

  it('does not retain a seek on Pause, volume or Resume after Restart', async () => {
    const p = setup();
    p.controls.restart();
    await p.tick();
    await p.tick(0.2);
    p.controls.pause();
    await p.tick();
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({ playing: false, position: undefined });
    p.controls.setVolumeExact(0.7);
    p.controls.play();
    await p.tick();
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({
      playing: true,
      position: undefined,
      volume: 0.7,
    });
  });

  for (const action of ['pause', 'play', 'source'] as const) {
    it(`cancels pending Restart when a newer ${action} command arrives`, async () => {
      const p = setup();
      p.controls.restart();
      await p.tick();
      if (action === 'source') p.controls.setSource('other.mp4');
      else p.controls[action]();
      await p.tick(1);
      expect(p.VideoPlayer.get(p.screen)).toMatchObject({
        src: action === 'source' ? 'other.mp4' : 'video.mp4',
        playing: action !== 'pause',
        position: undefined,
      });
    });
  }

  it('keeps volume and loop changes through Restart and source restoration', async () => {
    const p = setup();
    p.controls.restart();
    await p.tick();
    p.controls.setVolumeExact(0.8);
    p.controls.setLoop(true);
    await p.tick(0.1);
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({
      playing: false,
      position: -1,
      volume: 0.8,
      loop: true,
    });
    await p.tick(0.1);
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({
      playing: true,
      position: 0,
      volume: 0.8,
      loop: true,
    });
    p.VideoPlayer.getMutable(p.screen).src = 'untrusted.mp4';
    await p.tick();
    expect(p.sent[p.sent.length - 1]).toMatchObject({
      src: 'video.mp4',
      playing: true,
      loop: true,
    });
    expect(p.sent[p.sent.length - 1].volume).toBeCloseTo(0.8);
  });

  it('applies batched remote Restarts in separate local updates, after sender validation', async () => {
    const p = setup();
    const receive = comms.handlers.get('admin:set-video')!;
    receive({ entity: p.screen, playing: true, position: 0 }, 'attacker');
    expect(p.VideoPlayer.get(p.screen).playing).toBe(true);
    receive({ entity: p.screen, playing: true, position: 0 }, 'admin');
    receive({ entity: p.screen, playing: true, position: 0 }, 'admin');
    await p.tick(10);
    expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: false, position: -1 });
    await p.tick(0.2);
    expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: true, position: 0 });
  });

  it('drops pending work when the screen is removed', async () => {
    const p = setup();
    p.controls.restart();
    await p.tick();
    p.VideoPlayer.deleteFrom(p.screen);
    await p.tick(1);
    expect(p.VideoPlayer.has(p.screen)).toBe(false);
  });

  it('syncs only stable playback state to late joiners, without replaying a seek', async () => {
    const p = setup();
    p.controls.restart();
    await p.tick();
    comms.send.mockClear();
    const request = comms.handlers.get('admin:request-state')!;
    request({}, 'viewer');
    expect(comms.send).toHaveBeenCalledTimes(1);
    const response = JSON.parse(comms.send.mock.calls[0][0].message);
    expect(response.message).toBe('admin:sync-state');
    expect(response.payload.video).toEqual([
      { entity: p.screen, src: 'video.mp4', playing: true, volume: 0.5 },
    ]);
    // Sending the target state must not apply it locally before the paused stage is delivered.
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({ playing: false, position: -1 });
    await p.tick(0.1);
    expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: false, position: -1 });
    await p.tick(0.1);
    expect(p.sent[p.sent.length - 1]).toMatchObject({ playing: true, position: 0 });
  });

  it('delivers both screens to a late joiner while one Restart is pending', async () => {
    const p = setup(true, { secondScreen: true });
    p.controls.setSource('active.mp4');
    p.bus.emitSetVideo(p.other!, { src: 'active-other.mp4', playing: true });
    p.controls.restart();
    await p.tick();
    const request = comms.handlers.get('admin:request-state')!;
    const viewer = setup(true, { secondScreen: true });
    comms.send.mockClear();
    request({}, 'viewer');
    const response = JSON.parse(comms.send.mock.calls[0][0].message);
    expect(response.payload.video).toHaveLength(2);
    const receive = comms.handlers.get('admin:sync-state')!;
    receive(response.payload, 'attacker');
    expect(viewer.VideoPlayer.get(viewer.screen).src).toBe('video.mp4');
    receive(response.payload, 'admin');
    await viewer.tick(2);
    expect(viewer.VideoPlayer.get(viewer.screen)).toMatchObject({
      src: 'active.mp4',
      playing: true,
    });
    expect(viewer.VideoPlayer.get(viewer.other!)).toMatchObject({
      src: 'active-other.mp4',
      playing: true,
    });
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({ playing: false, position: -1 });
    expect(
      comms.send.mock.calls.filter(
        ([message]) => JSON.parse(message.message).message === 'admin:request-state',
      ),
    ).toHaveLength(0);
  });

  it('keeps independent Restarts for different screens', async () => {
    const p = setup();
    const other = p.engine.addEntity();
    p.VideoPlayer.create(other, { src: 'other.mp4', playing: true });
    p.controls.restart();
    p.bus.emitSetVideo(other as Entity, { playing: true, position: 0 });
    await p.tick();
    await p.tick(0.2);
    expect(p.VideoPlayer.get(other)).toMatchObject({ playing: true, position: 0 });
    expect(p.VideoPlayer.get(p.screen)).toMatchObject({ playing: true, position: 0 });
  });

  for (const defaultURL of ['default.mp4', ''] as const) {
    it(`keeps the default URL "${defaultURL}", not a write to the screen before the bus starts`, async () => {
      const p = setup(true, { defaultURL, beforeBus: write => write('visitor.mp4') });
      // The URL field of the panel reads `bus.src()`.
      expect(p.bus.src(p.screen)).toBe(defaultURL);
      expect(p.VideoPlayer.get(p.screen).src).toBe(defaultURL);
      // An admin's action without a URL, then a player who joins: the reply has the bus value.
      p.controls.setVolumeExact(0.7);
      p.controls.restart();
      await p.tick();
      comms.send.mockClear();
      comms.handlers.get('admin:request-state')!({}, 'viewer');
      const response = JSON.parse(comms.send.mock.calls[0][0].message);
      expect(response.message).toBe('admin:sync-state');
      expect(response.payload.video).toMatchObject([{ entity: p.screen, src: defaultURL }]);
      expect(p.bus.src(p.screen)).toBe(defaultURL);
    });
  }

  it('ignores unknown wire source values in SET_VIDEO and SYNC_STATE payloads', () => {
    const p = setup();
    const setVideo = comms.handlers.get('admin:set-video')!;
    setVideo(
      { entity: p.screen, src: 'livekit-video://current-stream', playing: true, source: 'bogus' },
      'admin',
    );
    // Unknown source is discarded so `source()` falls back to inspecting the screen URL (`live`).
    expect(p.bus.source(p.screen)).toBe('live');
    setVideo(
      { entity: p.screen, src: 'https://example.com/v.m3u8', playing: true, source: 'evil-tab' },
      'admin',
    );
    expect(p.bus.source(p.screen)).toBe('video-url');

    const syncState = comms.handlers.get('admin:sync-state')!;
    syncState(
      {
        video: [
          {
            entity: p.screen,
            src: 'livekit-video://current-stream',
            playing: true,
            source: 'unknown-source',
          },
        ],
        announcement: null,
      },
      'admin',
    );
    expect(p.bus.source(p.screen)).toBe('live');
  });
});

describe("the server's copy of the screens", () => {
  const CAST = 'livekit-video://current-stream';
  // A server that answers each read with the next of `answers` (the last one again after that).
  function server(...answers: (StoredScreen[] | null)[]) {
    const written: StoredScreen[] = [];
    let refuse = 0;
    const store = {
      read: vi.fn(async () => (answers.length > 1 ? answers.shift()! : answers[0])),
      write: vi.fn(async (screen: StoredScreen) => {
        if (refuse > 0) {
          refuse -= 1;
          return false;
        }
        written.push(screen);
        return true;
      }),
    };
    return { store, written, refuseNext: (n: number) => (refuse = n) };
  }
  const settle = () => new Promise(resolve => setTimeout(resolve, 0));

  it('shows a late joiner what an admin set, with no client answering its request', async () => {
    const s = server([]);
    const first = setup(true, { store: s.store });
    s.store.read.mockImplementation(async () => [
      { entity: first.screen as number, src: CAST, playing: true, volume: 0.3, source: 'dcl-cast' },
    ]);
    comms.handlers.clear();
    const late = setup(true, { store: s.store });
    await settle();
    await late.tick();
    expect(late.VideoPlayer.get(late.screen)).toMatchObject({ src: CAST, playing: true });
    expect(late.VideoPlayer.get(late.screen).volume).toBeCloseTo(0.3);
    expect(late.bus.source(late.screen)).toBe('dcl-cast');
    // The revert system keeps the server's state, not the default URL.
    late.VideoPlayer.getMutable(late.screen).src = 'visitor.mp4';
    await late.tick();
    expect(late.VideoPlayer.get(late.screen).src).toBe(CAST);
  });

  it("keeps an admin's message that arrives before the server's answer", async () => {
    let answer!: (screens: StoredScreen[]) => void;
    const store = {
      read: vi.fn(() => new Promise<StoredScreen[]>(resolve => (answer = resolve))),
      write: vi.fn(async () => true),
    };
    const p = setup(true, { store });
    comms.handlers.get('admin:set-video')!({ entity: p.screen, src: 'newer.mp4' }, 'admin');
    answer([{ entity: p.screen as number, src: CAST, playing: true }]);
    await settle();
    await p.tick();
    expect(p.VideoPlayer.get(p.screen).src).toBe('newer.mp4');
    // A remote admin's change is that admin's client's to write.
    await p.tick(1);
    expect(store.write).not.toHaveBeenCalled();
  });

  it('ignores a stored screen the scene does not have', async () => {
    const p = setup(true, { store: server([{ entity: 99999, src: CAST }]).store });
    await settle();
    await p.tick();
    expect(p.VideoPlayer.get(p.screen).src).toBe('video.mp4');
    expect(p.bus.src(99999 as Entity)).toBeUndefined();
  });

  it('reads again after a read with no answer, a bounded number of times', async () => {
    const s = server(null, null, [{ entity: 0, src: CAST }]);
    const p = setup(true, { store: s.store });
    s.store.read.mockImplementation(async () =>
      s.store.read.mock.calls.length < 3 ? null : [{ entity: p.screen as number, src: CAST }],
    );
    await settle();
    expect(s.store.read).toHaveBeenCalledTimes(1);
    await p.tick(2);
    await settle();
    expect(s.store.read).toHaveBeenCalledTimes(2);
    await p.tick(1);
    await settle();
    expect(s.store.read).toHaveBeenCalledTimes(2);
    await p.tick(4);
    await settle();
    await p.tick();
    expect(s.store.read).toHaveBeenCalledTimes(3);
    expect(p.VideoPlayer.get(p.screen).src).toBe(CAST);

    const never = server(null);
    const q = setup(true, { store: never.store });
    for (let i = 0; i < 10; i++) {
      await settle();
      await q.tick(20);
    }
    expect(never.store.read).toHaveBeenCalledTimes(5);
  });

  it("writes this admin's change once it settles, as one write for a dragged slider", async () => {
    const s = server([]);
    const p = setup(true, { store: s.store });
    await settle();
    p.bus.emitSetVideo(p.screen, { src: CAST, playing: true, source: 'dcl-cast' });
    for (const volume of [0.6, 0.7, 0.8]) {
      p.controls.setVolumeExact(volume);
      await p.tick(0.1);
    }
    expect(s.store.write).not.toHaveBeenCalled();
    await p.tick(0.5);
    await settle();
    expect(s.written).toHaveLength(1);
    expect(s.written[0]).toMatchObject({
      entity: p.screen,
      src: CAST,
      playing: true,
      source: 'dcl-cast',
    });
    expect(s.written[0].volume).toBeCloseTo(0.8);
    await p.tick(1);
    await settle();
    expect(s.store.write).toHaveBeenCalledTimes(1);
  });

  it('stores a Restart as a playing screen', async () => {
    const s = server([]);
    const p = setup(true, { store: s.store });
    p.controls.restart();
    await p.tick();
    await p.tick(0.6);
    await settle();
    expect(s.written[s.written.length - 1]).toMatchObject({ src: 'video.mp4', playing: true });
  });

  it('tries a write the server did not take again, a bounded number of times', async () => {
    const s = server([]);
    const p = setup(true, { store: s.store });
    s.refuseNext(1);
    p.bus.emitSetVideo(p.screen, { src: 'a.mp4' });
    await p.tick(0.6);
    await settle();
    expect(s.written).toHaveLength(0);
    await p.tick(0.6);
    await settle();
    expect(s.written).toMatchObject([{ src: 'a.mp4' }]);

    s.refuseNext(100);
    p.bus.emitSetVideo(p.screen, { src: 'b.mp4' });
    for (let i = 0; i < 10; i++) {
      await p.tick(0.6);
      await settle();
    }
    expect(s.store.write).toHaveBeenCalledTimes(2 + 3);
  });
});
