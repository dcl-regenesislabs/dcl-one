import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Entity } from '@dcl/ecs';
import { copyToClipboard } from '~system/RestrictedActions';
import type * as SdkCast from '@dcl/sdk/cast';
import type { Cast, State } from '@dcl/sdk/cast';
import { init, step, type Effect, type Event, type Fetched } from '@dcl/sdk/cast/machine';
import { clearAdminConfig, setAdminConfig } from '../src/admin-toolkit-ui/config';
import { icon } from '../src/admin-toolkit-ui/icons';
import { docsUrl } from '../src/admin-toolkit-ui/fetch-utils';
import {
  cast as openSharedCast,
  castState,
  closeCast,
  ensurePresenter,
  expiresIn,
  refusal,
} from '../src/admin-toolkit-ui/cast';
import { urlAction } from '../src/admin-toolkit-ui/VideoControl/utils';

// The panels read one handle. Here it is the library's own reducer; the test plays the explorer and
// the server: it reads the effects the reducer returns and sends the answers.
const T0 = 1_800_000_000_000;
const DAY = 86_400_000;
const ME = '0x00000000000000000000000000000000000000aa';
const OTHER = '0x00000000000000000000000000000000000000bb';
const LATE = '0x00000000000000000000000000000000000000cc';
const VISITOR = '0x00000000000000000000000000000000000000dd';
const ADMINS = [ME, OTHER, LATE].map(admin => ({ admin, name: admin, canBeRemoved: true }));
const BOT = 'presentation-bot:1';
const GATEKEEPER = 'https://node.test/comms-gatekeeper';

let cast: ReturnType<typeof follow>;

const QUIET = ['now', 'seq', 'stamp', 'sync'];
const shownState = (s: State) => JSON.stringify(s, (k, v) => (QUIET.includes(k) ? undefined : v));

function follow() {
  let now = T0;
  const [start, first] = init('owner', now);
  let state = start;
  let lastShown = shownState(state);
  const effects: Effect[] = [...first];
  const listeners: ((s: State) => void)[] = [];
  let opens = 0;
  let closes = 0;
  const send = (event: Event) => {
    const before = state;
    const [next, more] = step(state, event);
    state = next;
    effects.push(...more);
    if (state !== before && lastShown !== (lastShown = shownState(state))) {
      for (const fn of [...listeners]) fn(state);
    }
  };
  const last = (tag: Effect['tag'], of?: Fetched) =>
    effects.filter(f => f.tag === tag && (!of || (f.tag === 'fetch' && f.of === of))).pop() as
      | (Effect & { seq: number })
      | undefined;
  send({ tag: 'realm', baseUrl: 'https://node.test', preview: false, address: ME });
  return {
    get state(): State {
      return state;
    },
    get opens() {
      return opens;
    },
    get closes() {
      return closes;
    },
    get listenerCount() {
      return listeners.length;
    },
    open() {
      opens += 1;
      return {
        get state() {
          return state;
        },
        send: (cmd: never) => send({ tag: 'command', cmd }),
        onChange(fn: (s: State) => void) {
          listeners.push(fn);
          return () => {
            const i = listeners.indexOf(fn);
            if (i >= 0) listeners.splice(i, 1);
          };
        },
        close() {
          closes += 1;
          listeners.length = 0;
        },
      };
    },
    command: (cmd: never) => send({ tag: 'command', cmd }),
    tick: (ms = 0) => send({ tag: 'tick', now: (now += ms) }),
    answer: (of: Fetched, status: number, body: object = {}) =>
      send({ tag: 'answer', seq: last('fetch', of)!.seq, of, status, body: JSON.stringify(body) }),
    tracks: (identities: string[]) =>
      send({
        tag: 'tracks',
        seq: last('tracks')!.seq,
        tracks: identities.map(identity => ({ identity, trackSid: 'TR_1', sourceType: 2 })),
      }),
    packets: (sender: string, data: object) =>
      send({
        tag: 'packets',
        seq: last('packets')!.seq,
        packets: [{ sender, data: JSON.stringify(data) }],
      }),
    fetches: () => effects.flatMap(f => (f.tag === 'fetch' ? [`${f.method} ${f.url}`] : [])),
    published: () => effects.flatMap(f => (f.tag === 'publish' ? [JSON.parse(f.data)] : [])),
  };
}

vi.mock('@dcl/sdk/cast', async original => ({
  ...(await original<typeof SdkCast>()),
  openCast: (): Partial<Cast<'owner'>> => cast.open(),
}));

// The scene's text comms: a message that one client sends reaches every other client with the
// sender's address. `from` is the client that acts now.
type Handler = (payload: unknown, sender: string) => void;
type Peer = { address: string; handlers: Map<string, Handler> };
const net = vi.hoisted(() => ({ from: undefined as Peer | undefined, peers: [] as Peer[] }));
function as<T>(peer: Peer, act: () => T): T {
  const before = net.from;
  net.from = peer;
  try {
    return act();
  } finally {
    net.from = before;
  }
}
vi.mock('@dcl/sdk/message-bus', () => ({
  MessageBus: class {
    on = (type: string, handler: Handler) => net.from!.handlers.set(type, handler);
  },
}));
const fetched = vi.hoisted(() => [] as string[]);
// One stub file stands for every `~system` module, so one mock holds all of them.
vi.mock('~system/RestrictedActions', async original => ({
  ...(await original<object>()),
  copyToClipboard: vi.fn(),
  openExternalUrl: vi.fn(),
  getActiveVideoStreams: vi.fn(async () => ({ streams: [] })),
  signedFetch: async ({ url }: { url: string }) => {
    fetched.push(url);
    return { ok: true, body: JSON.stringify(url.endsWith('/scene-admin') ? ADMINS : {}) };
  },
  send: async ({ message }: { message: string }) => {
    const { message: type, payload } = JSON.parse(message);
    const from = net.from!;
    for (const to of net.peers)
      if (to !== from) as(to, () => to.handlers.get(type)?.(payload, from.address));
  },
}));

// A react-ecs tree as the panel returns it. A component with hooks (a button) stays a leaf: its props
// say what it shows and what a click does. React logs each hook it refuses.
vi.spyOn(console, 'error').mockImplementation(() => undefined);
type Node = { type: unknown; props: Record<string, any>; parent?: Node };
function nodes(tree: unknown, parent?: Node): Node[] {
  if (Array.isArray(tree)) return tree.flatMap(child => nodes(child, parent));
  if (!tree || typeof tree !== 'object') return [];
  const node: Node = { ...(tree as Node), parent };
  let inner: unknown = node.props.children;
  if (typeof node.type === 'function') {
    try {
      inner = node.type(node.props);
    } catch {
      inner = undefined;
    }
  }
  return [node, ...nodes(inner, node)];
}
const plain = (text: unknown) => (typeof text === 'string' ? text.replace(/<\/?b>/g, '') : '');
const said = ({ props }: Node) =>
  [props.value, props.label, props.title, props.text, props.uiText?.value]
    .map(plain)
    .filter(Boolean);
const texts = (tree: unknown) => nodes(tree).flatMap(said);
function handler(tree: unknown, what: string, who: Peer = me): () => void {
  const node = nodes(tree).find(
    n => n.props.id === what || said(n).includes(what) || n.props.name === what,
  );
  if (!node) throw new Error(`nothing to click: ${what}`);
  const on = (n: Node) => n.props.onClick ?? n.props.onMouseDown ?? n.props.onCopy;
  const fn = on(node) ?? on(node.parent!);
  return () => as(who, fn);
}
function click(tree: unknown, what: string, who: Peer = me) {
  handler(tree, what, who)();
}

/**
 * One player's copy of the scene: its own modules (view state, message bus), engine and screen. It
 * starts as the item does: it reads the admins, then joins the bus.
 */
async function join(address: string) {
  vi.resetModules();
  const { Engine } = await import('@dcl/ecs');
  const { default: ReactEcs, createReactBasedUiSystem } = await import('@dcl/react-ecs');
  const { createComponents } = await import('../src/definitions');
  const { getExplorerComponents } = await import('../src/components');
  const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
  const { state } = await import('../src/admin-toolkit-ui/store');
  const { initializeAdminData } = await import('../src/admin-toolkit-ui');
  const { getAdminMessageBus } = await import('../src/admin-toolkit-ui/admin-message-bus');
  const { cast: openPeerCast } = await import('../src/admin-toolkit-ui/cast');
  const { LiveStream } = await import('../src/admin-toolkit-ui/VideoControl/LiveStream');
  const { default: DclCast } = await import('../src/admin-toolkit-ui/VideoControl/DclCast');
  const { default: SharePresentationModal } = await import(
    '../src/admin-toolkit-ui/VideoControl/DclCast/SharePresentationModal'
  );
  const engine = Engine();
  createComponents(engine);
  const { VideoPlayer, UiText, UiTransform, UiInput, UiInputResult } =
    getExplorerComponents(engine);
  const entity = engine.addEntity();
  VideoPlayer.create(entity, { src: '' });
  const videoPlayers = [{ entity, customName: 'Screen' }];
  setAdminConfig({ videoControl: { isEnabled: true, videoPlayers } } as never, engine.addEntity());
  const peer: Peer = { address, handlers: new Map() };
  net.peers.push(peer);
  net.from = peer;
  await initializeAdminData(engine);
  net.from = undefined;
  if (ADMINS.some(a => a.admin === address)) openPeerCast();
  const video = () => VideoPlayer.getOrNull(entity) ?? undefined;
  return Object.assign(peer, {
    src: () => video()?.src,
    /** The `src` that the bus keeps for the screen. */
    kept: () => getAdminMessageBus().src(entity),
    set: (src: string) => as(peer, () => getAdminMessageBus().emitSetVideo(entity, { src })),
    /** A write to the component of the screen, as a visitor's client can make. */
    inject: (src: string) => {
      VideoPlayer.getMutable(entity).src = src;
    },
    setVolume: (volume: number) =>
      as(peer, () => getAdminMessageBus().emitSetVideo(entity, { volume })),
    stream: () => LiveStream({ engine, entity, video: video() }),
    room: () => DclCast({ engine, state, entity, video: video() }),
    /** The scene's frames, with this client as the one that sends. */
    frames: async (count = 3) => {
      for (let i = 0; i < count; i++) await as(peer, () => engine.update(1));
    },
    /** The Share modal on the real react-ecs renderer: it has hooks. */
    share(onClose: () => void) {
      const down = new Map<Entity, () => void>();
      const none = () => undefined;
      const pointer = {
        onPointerDown: ({ entity }: { entity: Entity }, cb: () => void) => down.set(entity, cb),
        removeOnPointerDown: (at: Entity) => down.delete(at),
        onPointerUp: none,
        removeOnPointerUp: none,
        onPointerHoverEnter: none,
        removeOnPointerHoverEnter: none,
        onPointerHoverLeave: none,
        removeOnPointerHoverLeave: none,
        onPointerDrag: none,
        removeOnPointerDrag: none,
        onPointerDragLocked: none,
        removeOnPointerDragLocked: none,
        onPointerDragEnd: none,
        removeOnPointerDragEnd: none,
      };
      const ui = createReactBasedUiSystem(engine, pointer as never);
      ui.setUiRenderer(() => ReactEcs.createElement(SharePresentationModal, { onClose }));
      return {
        texts: () => Array.from(engine.getEntitiesWith(UiText), ([, text]) => plain(text.value)),
        press(label: string) {
          for (const [labelled, text] of engine.getEntitiesWith(UiText)) {
            if (plain(text.value) !== label) continue;
            let at: Entity | undefined = labelled;
            while (at && !down.has(at)) at = UiTransform.getOrNull(at)?.parent as Entity;
            if (at) return as(peer, down.get(at)!);
          }
          throw new Error(`nothing to press: ${label}`);
        },
        type(value: string) {
          const [[input]] = engine.getEntitiesWith(UiInput);
          // The renderer reports typed text as a UiInputResult change on the input entity.
          (
            UiInputResult as unknown as { __onChangeCallbacks: (e: Entity, v: unknown) => void }
          ).__onChangeCallbacks(input, { value, isSubmit: false });
        },
        destroy: () => ui.destroy(),
      };
    },
  });
}
let me: Awaited<ReturnType<typeof join>>;
const stream = () => me.stream();
const room = () => me.room();

const key = (name: string, endsAt = T0 + 4 * DAY) => ({
  streaming_key: name,
  ends_at: endsAt,
  streaming_url: 'rtmp://node.test:1935/x',
});
const links = (name: string) => ({
  streamingKey: name,
  expiresAt: new Date(T0 + 4 * DAY).toISOString(),
  streamLink: `https://node.test/cast/s/${name}`,
  watcherLink: 'https://node.test/cast/w/place',
});

beforeEach(async () => {
  closeCast();
  cast = follow();
  net.peers.length = fetched.length = 0;
  me = await join(ME);
  vi.mocked(copyToClipboard).mockClear();
});

function withKey(name = 'KEY-1') {
  cast.tick();
  cast.answer('key', 200, key(name));
}

describe('when the place has a stream key', () => {
  beforeEach(() => withKey());

  it('should show the RTMP server and hide the key', () => {
    expect(texts(stream())).toContain('rtmp://node.test:1935/x');
    expect(texts(stream())).not.toContain('KEY-1');
  });

  it('should show and copy the key it holds without a request', () => {
    const before = cast.fetches().length;
    click(stream(), 'eye');
    expect(texts(stream())).toContain('KEY-1');
    click(stream(), 'video_control_copy_stream_key');
    expect(copyToClipboard).toHaveBeenCalledWith({ text: 'KEY-1' });
    expect(cast.fetches()).toHaveLength(before);
  });

  it('should give one expiry text to the Stream and the Cast sections', () => {
    cast.tick(1_000);
    expect(texts(stream())).toContain('Stream expires in 4 days');
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    expect(texts(room())).toContain('Expires in 4 days');
  });
});

describe('when the key is revoked while the panel is open', () => {
  beforeEach(() => {
    withKey();
    cast.tick(60_000);
    cast.answer('key', 404, { error: 'no streaming access' });
  });

  it('should say so and offer a new key', () => {
    expect(texts(stream())).toContain('The stream key was revoked.');
    expect(texts(stream())).toContain('Get Stream Key');
    expect(texts(stream())).not.toContain('rtmp://node.test:1935/x');
  });

  it('should not make a new key when the Cast section opens', () => {
    const before = cast.fetches().length;
    expect(texts(room())).toContain('Get Cast links');
    expect(cast.fetches()).toHaveLength(before);
  });
});

describe('when another admin makes a new key', () => {
  beforeEach(() => {
    withKey();
    cast.tick(60_000);
    cast.answer('key', 200, key('KEY-2'));
  });

  it('should say so and copy the new key', () => {
    expect(texts(stream())).toContain('Another admin made a new stream key.');
    click(stream(), 'video_control_copy_stream_key');
    expect(copyToClipboard).toHaveBeenCalledWith({ text: 'KEY-2' });
  });

  it('should keep the replacement key masked when the previous key was revealed and ignore stale copy handlers', async () => {
    cast = follow();
    me = await join(ME);
    vi.mocked(copyToClipboard).mockClear();
    withKey('KEY-1');
    click(stream(), 'eye');
    expect(texts(stream())).toContain('KEY-1');
    const staleCopyKey1 = handler(stream(), 'video_control_copy_stream_key');
    cast.tick(60_000);
    cast.answer('key', 200, key('KEY-2'));
    expect(texts(stream())).not.toContain('KEY-2');
    expect(texts(stream())).not.toContain('KEY-1');
    staleCopyKey1();
    expect(copyToClipboard).not.toHaveBeenCalled();
    click(stream(), 'eye');
    expect(texts(stream())).toContain('KEY-2');
  });
});

describe('when the key reaches its end', () => {
  beforeEach(() => {
    cast.tick();
    cast.answer('key', 200, key('KEY-1', T0 + 3_600_000));
  });

  it('should count the last day down', () => {
    cast.tick(1_000);
    expect(texts(stream())).toContain('Stream expires in 00:59:59');
  });

  it('should say that the key expired and offer a new one', () => {
    cast.tick(3_600_000);
    expect(texts(stream())).toContain('The stream key expired.');
    expect(texts(stream())).toContain('Get Stream Key');
  });
});

describe('when the admin revokes the key', () => {
  beforeEach(() => withKey());

  it('should ask first', () => {
    const before = cast.fetches().length;
    click(stream(), 'Revoke stream key');
    expect(texts(stream())).toContain('Revoke the stream key?');
    click(stream(), 'Cancel');
    expect(cast.fetches()).toHaveLength(before);
    expect(texts(stream())).toContain('rtmp://node.test:1935/x');
  });

  it('should send one revoke and then offer a new key', () => {
    click(stream(), 'Revoke stream key');
    click(stream(), 'Revoke');
    expect(cast.fetches().pop()).toBe(`DELETE ${GATEKEEPER}/scene-stream-access`);
    cast.answer('revoke', 204);
    expect(texts(stream())).toContain('Get Stream Key');
  });

  it('should show why the server refused', () => {
    click(stream(), 'Revoke stream key');
    click(stream(), 'Revoke');
    cast.answer('revoke', 403, { error: 'Only the owner can revoke' });
    expect(texts(stream())).toContain('Only the owner can revoke');
  });
});

describe('when the Cast section opens', () => {
  it('should not fetch links until explicitly requested, then copy the link once fetched', () => {
    withKey();
    const before = cast.fetches().length;
    expect(texts(room())).toContain('Get Cast links');
    expect(cast.fetches()).toHaveLength(before);
    click(room(), 'Get Cast links');
    expect(cast.fetches().filter(f => f.includes('generate-stream-link'))).toHaveLength(1);
    cast.answer('link', 200, links('KEY-1'));
    click(room(), 'dcl_cast_copy_stream_link');
    expect(copyToClipboard).toHaveBeenCalledWith({ text: 'https://node.test/cast/s/KEY-1' });
  });

  it('should ask before it resets the room, then wait for an explicit request for new links', () => {
    withKey();
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    const before = cast.fetches().length;
    click(room(), 'Reset room');
    expect(texts(room())).toContain('Reset the Cast room?');
    expect(cast.fetches()).toHaveLength(before);
    click(room(), 'Reset');
    expect(cast.fetches().pop()).toBe(`PUT ${GATEKEEPER}/scene-stream-access`);
    cast.answer('reset', 200, key('KEY-2'));
    expect(texts(room())).toContain('Get Cast links');
    expect(cast.fetches().filter(f => f.includes('generate-stream-link'))).toHaveLength(1);
    click(room(), 'Get Cast links');
    expect(cast.fetches().pop()).toBe(`GET ${GATEKEEPER}/cast/generate-stream-link`);
  });

  it('should disable confirmation while another Cast write is in flight', () => {
    withKey();
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    cast.tracks([BOT]);
    cast.command({ do: 'promote', who: ME } as never);
    click(room(), 'Reset room');
    const confirmBtn = nodes(room()).find(n => n.props.id === 'stream_key_confirm_remove');
    expect(confirmBtn?.props.disabled).toBe(true);
    const before = cast.fetches().length;
    click(room(), 'Reset');
    expect(cast.fetches()).toHaveLength(before);
  });

  it('should keep confirmation open if a background write starts between render and click', () => {
    withKey();
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    click(room(), 'Reset room');
    // Render Confirm while idle so its closure captured busy === false.
    const confirmTree = room();
    cast.tracks([BOT]);
    cast.command({ do: 'promote', who: ME } as never);
    const before = cast.fetches().length;
    click(confirmTree, 'Reset');
    expect(cast.fetches()).toHaveLength(before);
    expect(texts(room())).toContain('Reset the Cast room?');
  });
});

describe('when a presentation is on', () => {
  beforeEach(() => {
    withKey();
    cast.tracks([BOT]);
  });

  it('should show presentation controls even before Cast links are fetched', () => {
    expect(texts(room())).toContain('Presenting');
    expect(texts(room())).toContain('Get Cast links');
    click(room(), 'dcl_cast_stop');
    expect(cast.published()).toContainEqual({ type: 'presentation:stop' });
  });

  it('should show it with a stop control while no slide state arrives', () => {
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    expect(texts(room())).toContain('Presenting');
    expect(texts(room()).join()).not.toMatch(/Slide \d/);
    click(room(), 'dcl_cast_stop');
    expect(cast.published()).toContainEqual({ type: 'presentation:stop' });
  });

  describe('and this admin is not a presenter yet', () => {
    it('should promote this admin once, request the slides, and show the slide controls', async () => {
      const { ensurePresenter: promote } = await import('../src/admin-toolkit-ui/cast');
      promote(cast.state);
      promote(cast.state);
      const promotes = () =>
        cast.fetches().filter(f => f === `PUT ${GATEKEEPER}/cast/presenters/${ME}`);
      expect(promotes()).toHaveLength(1);
      cast.answer('promote', 200);
      expect(cast.published()).toContainEqual({ type: 'presentation:get-state' });
      cast.tick(1_000);
      cast.packets(BOT, { type: 'presentation:state', id: 'p', currentSlide: 0, slideCount: 4 });
      expect(texts(room())).toContain('Slide 1 of 4');
      expect(promotes()).toHaveLength(1);
    });

    it('should not retry promotion in a loop for the same presentation when refused, and recover for the next presentation', async () => {
      const { ensurePresenter: promote } = await import('../src/admin-toolkit-ui/cast');
      promote(cast.state);
      cast.answer('promote', 403, { error: 'Forbidden' });
      promote(cast.state);
      cast.tick(60_000);
      cast.answer('key', 500);
      promote(cast.state);
      const promotes = () =>
        cast.fetches().filter(f => f === `PUT ${GATEKEEPER}/cast/presenters/${ME}`);
      expect(promotes()).toHaveLength(1);
      // After the presentation ends, a subsequent presentation attempts promotion again.
      cast.tick(1_000);
      cast.tracks([]);
      promote(cast.state);
      cast.tick(1_000);
      cast.tracks([BOT]);
      promote(cast.state);
      expect(promotes()).toHaveLength(2);
    });

    it('should retry promotion from the follower loop after a transient 503 failure even when clock ticks suppress onChange', async () => {
      vi.resetModules();
      cast = follow();
      const { Engine } = await import('@dcl/ecs');
      const { createComponents } = await import('../src/definitions');
      const { getExplorerComponents } = await import('../src/components');
      const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
      const { createAdminToolkitUI } = await import('../src/admin-toolkit-ui');
      const engine = Engine();
      createComponents(engine);
      const { VideoPlayer } = getExplorerComponents(engine);
      const screen = engine.addEntity();
      VideoPlayer.create(screen, { src: '' });
      setAdminConfig(
        {
          videoControl: {
            isEnabled: true,
            videoPlayers: [{ entity: screen, customName: 'Screen' }],
          },
        } as never,
        engine.addEntity(),
      );
      const peer: Peer = { address: ME, handlers: new Map() };
      net.peers.push(peer);
      net.from = peer;
      const uiRoot = createAdminToolkitUI(
        engine,
        {} as never,
        { addUiRenderer: vi.fn() } as never,
        undefined,
        { getPlayer: () => ({ userId: ME }), onEnterScene: vi.fn() } as never,
      );
      await new Promise(resolve => setTimeout(resolve, 0));
      net.from = undefined;
      await engine.update(0.1);
      withKey();
      const promotes = () =>
        cast.fetches().filter(f => f === `PUT ${GATEKEEPER}/cast/presenters/${ME}`);
      // Presentation starts: follower onChange triggers initial promotion.
      cast.tracks([BOT]);
      expect(promotes()).toHaveLength(1);
      // Transient 503: follower must not immediately retry before the backoff window elapses.
      cast.answer('promote', 503, { error: 'Service unavailable' });
      await engine.update(0.1);
      expect(promotes()).toHaveLength(1);
      cast.tick(1_000);
      await engine.update(0.1);
      expect(promotes()).toHaveLength(1);
      // Clock-only tick past retry.ms suppresses onChange (QUIET), yet the follower system retries.
      cast.tick(2_000);
      await engine.update(0.1);
      expect(promotes()).toHaveLength(2);
      cast.answer('promote', 200);
      expect(cast.published()).toContainEqual({ type: 'presentation:get-state' });
      cast.tick(5_000);
      await engine.update(0.1);
      expect(promotes()).toHaveLength(2);
      engine.removeEntity(uiRoot);
      await engine.update(0.1);
    });

    it('should retry promotion from the follower loop after a write timeout once backoff elapses', async () => {
      vi.resetModules();
      cast = follow();
      const { Engine } = await import('@dcl/ecs');
      const { createComponents } = await import('../src/definitions');
      const { getExplorerComponents } = await import('../src/components');
      const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
      const { createAdminToolkitUI } = await import('../src/admin-toolkit-ui');
      const engine = Engine();
      createComponents(engine);
      const { VideoPlayer } = getExplorerComponents(engine);
      const screen = engine.addEntity();
      VideoPlayer.create(screen, { src: '' });
      setAdminConfig(
        {
          videoControl: {
            isEnabled: true,
            videoPlayers: [{ entity: screen, customName: 'Screen' }],
          },
        } as never,
        engine.addEntity(),
      );
      const peer: Peer = { address: ME, handlers: new Map() };
      net.peers.push(peer);
      net.from = peer;
      const uiRoot = createAdminToolkitUI(
        engine,
        {} as never,
        { addUiRenderer: vi.fn() } as never,
        undefined,
        { getPlayer: () => ({ userId: ME }), onEnterScene: vi.fn() } as never,
      );
      await new Promise(resolve => setTimeout(resolve, 0));
      net.from = undefined;
      await engine.update(0.1);
      withKey();
      const promotes = () =>
        cast.fetches().filter(f => f === `PUT ${GATEKEEPER}/cast/presenters/${ME}`);
      // Presentation starts: follower triggers initial promote write.
      cast.tracks([BOT]);
      expect(promotes()).toHaveLength(1);
      // Advance past the 30s write deadline with no answer: reducer records a `timeout` error.
      cast.tick(30_000);
      expect(cast.state.tag === 'following' && cast.state.error?.code).toBe('timeout');
      await engine.update(0.1);
      expect(promotes()).toHaveLength(1);
      // Do not retry before the 2s backoff elapses.
      cast.tick(1_000);
      await engine.update(0.1);
      expect(promotes()).toHaveLength(1);
      // Once past the backoff, the follower retries and succeeds.
      cast.tick(2_000);
      await engine.update(0.1);
      expect(promotes()).toHaveLength(2);
      cast.answer('promote', 200);
      expect(cast.published()).toContainEqual({ type: 'presentation:get-state' });
      engine.removeEntity(uiRoot);
      await engine.update(0.1);
    });
  });

  describe('and this admin is a presenter', () => {
    beforeEach(() => {
      cast.tick(1_000);
      cast.answer('presenters', 200, { presenters: [ME] });
      cast.tick(1_000);
    });

    it('should show the slide controls when the bot states the slides', () => {
      cast.packets(BOT, { type: 'presentation:state', id: 'p', currentSlide: 1, slideCount: 6 });
      expect(texts(room())).toContain('Slide 2 of 6');
      click(room(), 'dcl_cast_next');
      expect(cast.published()).toContainEqual({ type: 'presentation:navigate', action: 'next' });
    });

    describe('and the slide has a video', () => {
      const slide = { type: 'presentation:state', id: 'p', slideCount: 6, slideVideos: [{}] };

      it('should offer the play while the bot does not say that the video plays', () => {
        cast.packets(BOT, { ...slide, videoState: 'idle' });
        expect(texts(room())).not.toContain('Pause video');
        click(room(), 'Play video');
        expect(cast.published()).toContainEqual({ type: 'presentation:video:play', videoIndex: 0 });
      });

      it('should offer the pause while the bot says that the video plays', () => {
        cast.packets(BOT, { ...slide, videoState: 'playing' });
        expect(texts(room())).not.toContain('Play video');
        click(room(), 'Pause video');
        expect(cast.published()).toContainEqual({ type: 'presentation:video:pause' });
      });
    });

    it('should not take the slides from a wallet', () => {
      cast.packets(ME, { type: 'presentation:state', id: 'p', currentSlide: 1, slideCount: 6 });
      expect(texts(room()).join()).not.toMatch(/Slide \d/);
      expect(texts(room())).toContain('Presenting');
    });
  });
});

describe('when two admins are in the scene', () => {
  let other: typeof me;
  const said = (who: typeof me) => [...texts(who.stream()), ...texts(who.room())];
  beforeEach(async () => {
    other = await join(OTHER);
    withKey();
    click(room(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
  });

  it('should show the stream that one of them activates as active on both panels', () => {
    click(other.stream(), 'video_control_stream_activate', other);
    expect(me.src()).toBe('livekit-video://current-stream');
    for (const who of [me, other]) {
      expect(said(who)).toContain('Deactivate');
      expect(said(who)).toContain('Activate room');
    }
  });

  it('should show the Cast room that one of them activates as active on both panels', () => {
    click(me.stream(), 'video_control_stream_activate');
    click(other.room(), 'Activate room', other);
    for (const who of [me, other]) {
      expect(said(who)).toContain('Activate');
      expect(said(who)).toContain('Deactivate room');
    }
  });

  it('should show no active source on both panels when one of them deactivates', () => {
    click(me.room(), 'Activate room');
    click(other.room(), 'Deactivate room', other);
    expect(me.src()).toBe('');
    for (const who of [me, other]) {
      expect(said(who)).toContain('Activate');
      expect(said(who)).toContain('Activate room');
    }
  });

  it('should keep the active source when an admin changes the volume only', () => {
    click(me.room(), 'Activate room');
    other.setVolume(0.5);
    for (const who of [me, other]) expect(said(who)).toContain('Deactivate room');
  });

  it('should show the stream as active on the panel of an admin who joins later', async () => {
    click(other.stream(), 'video_control_stream_activate', other);
    const late = await join(LATE);
    expect(late.src()).toBe('livekit-video://current-stream');
    expect(said(late)).toContain('Deactivate');
    expect(said(late)).toContain('Activate room');
  });

  it('should show the Cast room as active on the panel of an admin who joins later', async () => {
    click(other.room(), 'Activate room', other);
    const late = await join(LATE);
    expect(said(late)).toContain('Activate');
    expect(said(late)).toContain('Deactivate room');
  });
});

describe('when the admin shares a presentation', () => {
  let modal: ReturnType<typeof me.share>;
  let closed: number;
  beforeEach(async () => {
    withKey();
    closed = 0;
    modal = me.share(() => closed++);
    await me.frames();
    modal.type('https://node.test/slides.pdf');
    await me.frames();
    modal.press('Share');
    await me.frames();
  });
  afterEach(() => modal.destroy());

  it('should close when the presentation was sent', async () => {
    expect(modal.texts()).toContain('Sharing...');
    expect(closed).toBe(0);
    cast.answer('present', 200, { url: 'wss://node.test', token: 'TOKEN' });
    cast.answer('slides', 200);
    await me.frames();
    expect(closed).toBe(1);
  });

  it('should stay open with the refusal when another request fails after it', async () => {
    cast.answer('present', 503, { error: 'No presenter is free' });
    await me.frames();
    expect(modal.texts()).toContain('No presenter is free');
    // The key poll fails next, and the Cast state keeps that failure in place of the first one.
    cast.tick(60_000);
    cast.answer('key', 503);
    expect(refusal(cast.state, ['present', 'slides'])).toBe('');
    await me.frames();
    expect(modal.texts()).toContain('No presenter is free');
    expect(closed).toBe(0);
  });
});

describe('the state that the bus keeps for a screen', () => {
  const playing = 'https://node.test/a.m3u8';
  const forged = 'https://visitor.test/x.m3u8';
  let other: typeof me;
  beforeEach(async () => {
    other = await join(OTHER);
  });

  it('should keep the URL of the admins when a visitor writes the component', () => {
    other.set(playing);
    me.inject(forged);
    other.setVolume(0.5);
    expect(me.kept()).toBe(playing);
    expect(me.src()).toBe(playing);
  });

  it('should send the URL of the admins to a player who joins', async () => {
    other.set(playing);
    me.inject(forged);
    other.inject(forged);
    const late = await join(LATE);
    expect(late.kept()).toBe(playing);
    expect(late.src()).toBe(playing);
  });
});

describe('when a visitor enters the scene', () => {
  it('should read the admins and the screens, and not ask for the ban list', async () => {
    fetched.length = 0;
    await join(VISITOR);
    expect(fetched).toEqual([
      'https://comms-gatekeeper.decentraland.org/scene-admin',
      'https://comms-gatekeeper.decentraland.org/scene-screens',
    ]);
  });
});

describe('the control of the URL section', () => {
  const playing = 'https://node.test/a.m3u8';

  it("should show the screen's state while the admin typed nothing", () => {
    expect(urlAction(playing, '')).toBe('Deactivate');
    expect(urlAction(playing, playing)).toBe('Deactivate');
    expect(urlAction('', '')).toBe('Activate');
    expect(urlAction('livekit-video://current-stream', playing)).toBe('Activate');
  });

  it('should offer the update for another URL', () => {
    expect(urlAction(playing, 'https://node.test/b.m3u8')).toBe('Update');
  });
});

describe('expiresIn', () => {
  it('should give the nearest day from one day up and the clock below', () => {
    expect(expiresIn(T0 + 4 * DAY, T0 + 1_000)).toBe('4 days');
    expect(expiresIn(T0 + DAY, T0)).toBe('1 day');
    expect(expiresIn(T0 + DAY, T0 + 1_000)).toBe('23:59:59');
    expect(expiresIn(T0, T0 + 1_000)).toBe('00:00:00');
  });
});

describe('the hosts of the panel', () => {
  const help = '/creator/scene-editor/live-ops/live-streaming';

  it('should serve icons from the asset bucket even when setAdminConfig is injected', () => {
    setAdminConfig({} as never, 513 as Entity);
    expect(icon('eye')).toBe(
      'https://builder-items.decentraland.org/admin_toolkit/assets/icons/reskin/eye.png',
    );
    clearAdminConfig(513 as Entity);
    expect(icon('eye')).toBe(
      'https://builder-items.decentraland.org/admin_toolkit/assets/icons/reskin/eye.png',
    );
  });

  it('should open the docs on the fixed docs host', () => {
    expect(docsUrl(help)).toBe(`https://docs.decentraland.org${help}`);
  });
});

describe('refusal and busy writes', () => {
  it('should surface a busy error while an unrelated write is in flight', () => {
    withKey();
    cast.tracks([BOT]);
    cast.command({ do: 'promote', who: ME } as never);
    cast.command({ do: 'present', file: 'https://example.com/slides.pdf' } as never);
    expect(refusal(cast.state, ['present', 'slides'])).toBe('Wait for the last request to end.');
  });

  it('should hide stale errors while a matching write is in flight', () => {
    withKey();
    cast.command({ do: 'present', file: 'https://example.com/bad.pdf' } as never);
    cast.answer('present', 400, { error: 'Bad slides' });
    expect(refusal(cast.state, ['present', 'slides'])).toBe('Bad slides');
    cast.command({ do: 'present', file: 'https://example.com/good.pdf' } as never);
    expect(refusal(cast.state, ['present', 'slides'])).toBe('');
  });
});

describe('Cast handle lifecycle', () => {
  it('should not create an owner handle from render paths or closed ensurePresenter()', async () => {
    vi.resetModules();
    cast = follow();
    const { Engine } = await import('@dcl/ecs');
    const { createComponents } = await import('../src/definitions');
    const { getExplorerComponents } = await import('../src/components');
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { default: DclCast } = await import('../src/admin-toolkit-ui/VideoControl/DclCast');
    const { LiveStream } = await import('../src/admin-toolkit-ui/VideoControl/LiveStream');
    const { ensurePresenter: promote, castState: readState } = await import(
      '../src/admin-toolkit-ui/cast'
    );
    const engine = Engine();
    createComponents(engine);
    const { VideoPlayer } = getExplorerComponents(engine);
    const screen = engine.addEntity();
    VideoPlayer.create(screen, { src: '' });
    expect(readState()).toBeUndefined();
    LiveStream({ engine, entity: screen, video: undefined });
    DclCast({ engine, state, entity: screen, video: undefined });
    promote(cast.state);
    expect(cast.opens).toBe(0);
  });

  it('should close the shared handle and reset promotion guard on closeCast()', () => {
    cast = follow();
    withKey();
    cast.tracks([BOT]);
    openSharedCast();
    ensurePresenter(castState());
    expect(cast.opens).toBe(1);
    expect(cast.closes).toBe(0);
    closeCast();
    expect(cast.closes).toBe(1);
    expect(castState()).toBeUndefined();
    cast.answer('promote', 403, { error: 'Forbidden' });
    // Calling ensurePresenter while closed does not reopen the handle.
    ensurePresenter(cast.state);
    expect(cast.opens).toBe(1);
    // Re-opening via the follower allows promotion again without stale poisoning.
    openSharedCast();
    ensurePresenter(castState());
    expect(cast.opens).toBe(2);
    expect(
      cast.fetches().filter(f => f === `PUT ${GATEKEEPER}/cast/presenters/${ME}`),
    ).toHaveLength(2);
  });

  it('should tear down the Cast handle, open modals, and in-flight showcase fetch on admin revocation and uiRoot removal', async () => {
    vi.resetModules();
    cast = follow();
    const { getActiveVideoStreams } = await import('~system/CommsApi');
    let resolveStreams!: (v: { streams: never[] }) => void;
    vi.mocked(getActiveVideoStreams).mockImplementation(
      () => new Promise(resolve => (resolveStreams = resolve)) as never,
    );
    const { Engine } = await import('@dcl/ecs');
    const { createComponents } = await import('../src/definitions');
    const { getExplorerComponents } = await import('../src/components');
    const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { ask, openSharePresentation, closeSharePresentation } = await import(
      '../src/admin-toolkit-ui/actions'
    );
    const { default: DclCast } = await import('../src/admin-toolkit-ui/VideoControl/DclCast');
    const { createAdminToolkitUI } = await import('../src/admin-toolkit-ui');
    const engine = Engine();
    createComponents(engine);
    const { VideoPlayer } = getExplorerComponents(engine);
    const screen = engine.addEntity();
    VideoPlayer.create(screen, { src: '' });
    setAdminConfig(
      {
        videoControl: { isEnabled: true, videoPlayers: [{ entity: screen, customName: 'Screen' }] },
      } as never,
      engine.addEntity(),
    );
    let currentPlayer: { userId: string } | null = { userId: ME };
    const peer: Peer = { address: ME, handlers: new Map() };
    net.peers.push(peer);
    net.from = peer;
    const addUiRenderer = vi.fn();
    const uiRoot = createAdminToolkitUI(
      engine,
      {} as never,
      { addUiRenderer } as never,
      undefined,
      { getPlayer: () => currentPlayer, onEnterScene: vi.fn() } as never,
    );
    await new Promise(resolve => setTimeout(resolve, 0));
    net.from = undefined;
    // Tick once as admin: opens Cast handle and subscribes.
    await engine.update(0.1);
    expect(cast.opens).toBe(1);
    expect(cast.listenerCount).toBe(1);
    // Open Cast links, confirmation, share modal, and double-click Speakers while fetch is pending.
    withKey();
    const renderRoom = () => DclCast({ engine, state, entity: screen, video: undefined });
    click(renderRoom(), 'Get Cast links');
    cast.answer('link', 200, links('KEY-1'));
    const roomTree = renderRoom();
    click(roomTree, 'dcl_cast_showcase_list');
    click(roomTree, 'dcl_cast_showcase_list');
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(1);
    openSharePresentation(closeSharePresentation);
    ask('room');
    // Revoke admin (visitor): closes handle, closes modals/confirm, and aborts pending showcase fetch.
    currentPlayer = { userId: VISITOR };
    await engine.update(0.1);
    expect(cast.closes).toBe(1);
    expect(cast.listenerCount).toBe(0);
    expect(state.videoControl.ask).toBeUndefined();
    expect(state.videoControl.sharePresentation.show).toBe(false);
    expect(state.videoControl.showcase.show).toBe(false);
    // Resolving the aborted showcase fetch must not reopen the modal or start polling.
    resolveStreams({ streams: [] });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(false);
    // Rendering the UI tree as a non-admin must not reopen the Cast handle.
    const renderUi = addUiRenderer.mock.calls[0][1] as () => unknown;
    renderUi();
    expect(cast.opens).toBe(1);
    // Become admin again: re-attaches cleanly.
    currentPlayer = { userId: ME };
    await engine.update(0.1);
    expect(cast.opens).toBe(2);
    expect(cast.listenerCount).toBe(1);
    // Remove uiRoot: detaches, closes handle, and stops watching.
    engine.removeEntity(uiRoot);
    await engine.update(0.1);
    expect(cast.closes).toBe(2);
    expect(cast.listenerCount).toBe(0);
    vi.mocked(getActiveVideoStreams).mockImplementation(async () => ({ streams: [] }));
  });

  it('should ignore stale Cast, Stream, and copy callbacks after detach and across re-attach', async () => {
    vi.resetModules();
    cast = follow();
    const { getActiveVideoStreams } = await import('~system/CommsApi');
    const { copyToClipboard: copyMock } = await import('~system/RestrictedActions');
    vi.mocked(getActiveVideoStreams).mockClear();
    vi.mocked(getActiveVideoStreams).mockImplementation(async () => ({ streams: [] }));
    vi.mocked(copyMock).mockClear();
    const { Engine } = await import('@dcl/ecs');
    const { createComponents } = await import('../src/definitions');
    const { getExplorerComponents } = await import('../src/components');
    const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { default: DclCast } = await import('../src/admin-toolkit-ui/VideoControl/DclCast');
    const { LiveStream } = await import('../src/admin-toolkit-ui/VideoControl/LiveStream');
    const { createAdminToolkitUI } = await import('../src/admin-toolkit-ui');
    const engine = Engine();
    createComponents(engine);
    const { VideoPlayer } = getExplorerComponents(engine);
    const screen = engine.addEntity();
    VideoPlayer.create(screen, { src: '' });
    setAdminConfig(
      {
        videoControl: { isEnabled: true, videoPlayers: [{ entity: screen, customName: 'Screen' }] },
      } as never,
      engine.addEntity(),
    );
    let currentPlayer: { userId: string } | null = { userId: ME };
    const peer: Peer = { address: ME, handlers: new Map() };
    net.peers.push(peer);
    net.from = peer;
    const uiRoot = createAdminToolkitUI(
      engine,
      {} as never,
      { addUiRenderer: vi.fn() } as never,
      undefined,
      { getPlayer: () => currentPlayer, onEnterScene: vi.fn() } as never,
    );
    await new Promise(resolve => setTimeout(resolve, 0));
    net.from = undefined;
    await engine.update(0.1);
    withKey();
    const renderRoom = () =>
      DclCast({ engine, state, entity: screen, video: VideoPlayer.getOrNull(screen) ?? undefined });
    const renderStream = () =>
      LiveStream({ engine, entity: screen, video: VideoPlayer.getOrNull(screen) ?? undefined });
    click(renderRoom(), 'Get Cast links', peer);
    cast.answer('link', 200, links('KEY-1'));
    click(renderRoom(), 'Activate room', peer);
    expect(VideoPlayer.get(screen).src).toBe('livekit-video://current-stream');

    // Capture real callbacks while attached as admin (before revealing, so staleEye would try to reveal).
    const roomTree = renderRoom();
    const streamTree = renderStream();
    const staleSpeakers = handler(roomTree, 'dcl_cast_showcase_list', peer);
    const staleCopyStreamLink = handler(roomTree, 'dcl_cast_copy_stream_link', peer);
    const staleCopyWatcherLink = handler(roomTree, 'dcl_cast_copy_watcher_link', peer);
    const staleSharePres = handler(roomTree, 'dcl_cast_share_presentation_id', peer);
    const staleResetRoom = handler(roomTree, 'Reset room', peer);
    const staleDeactivateRoom = handler(roomTree, 'Deactivate room', peer);
    const staleEye = handler(streamTree, 'eye', peer);
    const staleCopyStreamKey = handler(streamTree, 'video_control_copy_stream_key', peer);
    const staleCopyRtmp = handler(streamTree, 'video_control_copy_rtmp_server', peer);
    const staleRevokeKey = handler(streamTree, 'Revoke stream key', peer);
    const staleResetKey = handler(streamTree, 'Reset stream key', peer);
    const staleStreamActivate = handler(streamTree, 'video_control_stream_activate', peer);

    // Reveal the stream key so closeCast() must clear an active non-zero reveal timer.
    click(renderStream(), 'eye', peer);
    expect(state.videoControl.keyShown?.key).toBe('KEY-1');
    expect(state.videoControl.keyShown?.until).toBeGreaterThan(Date.now());

    // Open showcase while attached and capture its callbacks.
    staleSpeakers();
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(true);
    const staleSelectTrack = state.videoControl.showcase.onSelectTrack!;
    const staleSetDefault = state.videoControl.showcase.onSetDefault!;
    const staleCloseShowcase = state.videoControl.showcase.onClose!;
    vi.mocked(getActiveVideoStreams).mockClear();

    const invokeAllStale = async () => {
      staleSpeakers();
      await new Promise(resolve => setTimeout(resolve, 0));
      await engine.update(1.1);
      staleCopyStreamLink();
      staleCopyWatcherLink();
      staleSharePres();
      staleResetRoom();
      staleDeactivateRoom();
      staleEye();
      staleCopyStreamKey();
      staleCopyRtmp();
      staleRevokeKey();
      staleResetKey();
      staleStreamActivate();
      staleSelectTrack({
        sid: 'livekit-video://speaker-1',
        name: 'Alice',
        identity: 'alice',
        sourceType: 1,
      });
      staleSetDefault();
    };

    // Revoke admin: detaches Cast, clears active key reveal timer, closes showcase, stops polling.
    currentPlayer = { userId: VISITOR };
    await engine.update(0.1);
    expect(cast.closes).toBe(1);
    expect(state.videoControl.keyShown).toBeUndefined();
    expect(state.videoControl.showcase.show).toBe(false);

    // Invoking captured callbacks while detached must not copy credentials, mutate state, or poll.
    await invokeAllStale();
    expect(vi.mocked(copyMock)).not.toHaveBeenCalled();
    expect(vi.mocked(getActiveVideoStreams)).not.toHaveBeenCalled();
    expect(state.videoControl.showcase.show).toBe(false);
    expect(state.videoControl.sharePresentation.show).toBe(false);
    expect(state.videoControl.ask).toBeUndefined();
    expect(state.videoControl.keyShown).toBeUndefined();
    expect(VideoPlayer.get(screen).src).toBe('livekit-video://current-stream');

    // Re-attach as admin (new attachment generation): old callbacks must STILL have no effect.
    currentPlayer = { userId: ME };
    await engine.update(0.1);
    expect(cast.opens).toBe(2);
    await invokeAllStale();
    expect(vi.mocked(copyMock)).not.toHaveBeenCalled();
    expect(vi.mocked(getActiveVideoStreams)).not.toHaveBeenCalled();
    expect(state.videoControl.showcase.show).toBe(false);
    expect(state.videoControl.sharePresentation.show).toBe(false);
    expect(state.videoControl.ask).toBeUndefined();
    expect(state.videoControl.keyShown).toBeUndefined();
    expect(VideoPlayer.get(screen).src).toBe('livekit-video://current-stream');

    // Fresh controls from the new attachment work normally, and old onClose cannot kill the showcase.
    click(renderStream(), 'video_control_copy_stream_key', peer);
    expect(vi.mocked(copyMock)).toHaveBeenCalledWith({ text: 'KEY-1' });
    click(renderRoom(), 'dcl_cast_showcase_list', peer);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(true);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(1);
    // Selecting a speaker track keeps legacy `showcase.activeTrackSid` synced for older AdminPanel copies.
    state.videoControl.showcase.onSelectTrack!({
      sid: 'livekit-video://speaker-2',
      name: 'Bob',
      identity: 'bob',
      sourceType: 1,
    });
    await engine.update(0.1);
    expect(state.videoControl.showcase.activeTrackSid).toBe('livekit-video://speaker-2');
    staleCloseShowcase();
    expect(state.videoControl.showcase.show).toBe(true);
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(2);

    // Clean up.
    engine.removeEntity(uiRoot);
    await engine.update(0.1);
  });

  it('should swallow transient getActiveVideoStreams rejections and give up a read that never settles, on showcase open and polling ticks', async () => {
    vi.resetModules();
    cast = follow();
    const { getActiveVideoStreams } = await import('~system/CommsApi');
    vi.mocked(getActiveVideoStreams).mockClear();
    vi.mocked(getActiveVideoStreams)
      .mockRejectedValueOnce(new Error('comms temporarily unavailable'))
      .mockRejectedValueOnce(new Error('poll failure'))
      .mockResolvedValueOnce({
        streams: [{ trackSid: 'livekit-video://s1', identity: 'alice', sourceType: 1 }],
      } as never);
    const { Engine } = await import('@dcl/ecs');
    const { createComponents } = await import('../src/definitions');
    const { getExplorerComponents } = await import('../src/components');
    const { setAdminConfig } = await import('../src/admin-toolkit-ui/config');
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { default: DclCast } = await import('../src/admin-toolkit-ui/VideoControl/DclCast');
    const { createAdminToolkitUI } = await import('../src/admin-toolkit-ui');
    const engine = Engine();
    createComponents(engine);
    const { VideoPlayer } = getExplorerComponents(engine);
    const screen = engine.addEntity();
    VideoPlayer.create(screen, { src: '' });
    setAdminConfig(
      {
        videoControl: { isEnabled: true, videoPlayers: [{ entity: screen, customName: 'Screen' }] },
      } as never,
      engine.addEntity(),
    );
    const peer: Peer = { address: ME, handlers: new Map() };
    net.peers.push(peer);
    net.from = peer;
    const uiRoot = createAdminToolkitUI(
      engine,
      {} as never,
      { addUiRenderer: vi.fn() } as never,
      undefined,
      { getPlayer: () => ({ userId: ME }), onEnterScene: vi.fn() } as never,
    );
    await new Promise(resolve => setTimeout(resolve, 0));
    net.from = undefined;
    await engine.update(0.1);
    withKey();
    const renderRoom = () =>
      DclCast({ engine, state, entity: screen, video: VideoPlayer.getOrNull(screen) ?? undefined });
    click(renderRoom(), 'Get Cast links', peer);
    cast.answer('link', 200, links('KEY-1'));

    // Initial click rejects without unhandled rejection and still opens the showcase.
    click(renderRoom(), 'dcl_cast_showcase_list', peer);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(true);
    expect(state.videoControl.participants).toHaveLength(0);

    // First polling tick rejects without unhandled rejection.
    await engine.update(1.1);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.participants).toHaveLength(0);

    // Next polling tick succeeds and populates participants.
    await engine.update(1.1);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.participants).toHaveLength(1);
    expect(state.videoControl.participants[0].identity).toBe('alice');

    // A tick during a pending read starts no second read. The tick after the read ends reads again.
    let endRead: (value: { streams: never[] }) => void = () => {};
    vi.mocked(getActiveVideoStreams).mockClear();
    vi.mocked(getActiveVideoStreams).mockImplementationOnce(
      () => new Promise(resolve => (endRead = resolve)),
    );
    await engine.update(1.1);
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(1);
    endRead({ streams: [] });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.participants).toHaveLength(0);
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(2);
    await new Promise(resolve => setTimeout(resolve, 0));

    // A read that never settles is given up at the deadline: the next tick reads again, and the
    // late answer of the read that was given up does not replace the list.
    const { STREAM_READ_DEADLINE_MS } = await import(
      '../src/admin-toolkit-ui/VideoControl/DclCast'
    );
    const alice = {
      streams: [{ trackSid: 'livekit-video://s1', identity: 'alice', sourceType: 1 }],
    };
    let endLateRead: (value: typeof alice) => void = () => {};
    vi.mocked(getActiveVideoStreams).mockClear();
    vi.mocked(getActiveVideoStreams).mockImplementationOnce(
      () => new Promise(resolve => (endLateRead = resolve as never)),
    );
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(1);
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(1);
    await engine.update(STREAM_READ_DEADLINE_MS / 1000);
    await new Promise(resolve => setTimeout(resolve, 0));
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(2);
    await new Promise(resolve => setTimeout(resolve, 0));
    endLateRead(alice);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.participants).toHaveLength(0);

    // The Speakers button after a close: a first read that never settles does not hold it.
    state.videoControl.showcase.onClose?.();
    expect(state.videoControl.showcase.show).toBe(false);
    vi.mocked(getActiveVideoStreams).mockClear();
    vi.mocked(getActiveVideoStreams).mockImplementationOnce(() => new Promise(() => {}));
    click(renderRoom(), 'dcl_cast_showcase_list', peer);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(false);
    await engine.update(STREAM_READ_DEADLINE_MS / 1000);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(state.videoControl.showcase.show).toBe(true);
    await engine.update(1.1);
    expect(vi.mocked(getActiveVideoStreams)).toHaveBeenCalledTimes(2);

    engine.removeEntity(uiRoot);
    await engine.update(0.1);
    vi.mocked(getActiveVideoStreams).mockImplementation(async () => ({ streams: [] }));
  });

  it('should keep an open confirmation when selectVideoSubTab targets the already-selected tab, and clear it on tab switch', async () => {
    vi.resetModules();
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { ask, selectVideoSubTab } = await import('../src/admin-toolkit-ui/actions');
    selectVideoSubTab('live');
    ask('revoke');
    // Re-selecting the same tab (e.g., when another admin changes the screen source) preserves ask.
    selectVideoSubTab('live');
    expect(state.videoControl.ask).toBe('revoke');
    // Switching to another tab clears ask.
    selectVideoSubTab('dcl-cast');
    expect(state.videoControl.ask).toBeUndefined();
  });

  it('should not move the open video section under an open confirmation or a typed URL', async () => {
    vi.resetModules();
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { TabType } = await import('../src/admin-toolkit-ui/types');
    const { ask, followVideoSubTab, selectVideoSubTab, setUrlEdited, showPresentation } =
      await import('../src/admin-toolkit-ui/actions');
    state.panelOpen = true;
    state.activeTab = TabType.VIDEO_CONTROL;
    selectVideoSubTab('live');
    ask('revoke');
    // Another admin's source and a presentation that starts both come through these two.
    expect(followVideoSubTab('dcl-cast')).toBe(false);
    showPresentation();
    expect(state.videoControl).toMatchObject({ selectedTab: 'live', ask: 'revoke' });
    ask(undefined);
    selectVideoSubTab('video-url');
    setUrlEdited(true);
    expect(followVideoSubTab('live')).toBe(false);
    expect(state.videoControl.selectedTab).toBe('video-url');
    setUrlEdited(false);
    expect(followVideoSubTab('live')).toBe(true);
    expect(state.videoControl.selectedTab).toBe('live');
  });

  it('should follow a remote change while the video section is not on screen', async () => {
    vi.resetModules();
    const { state } = await import('../src/admin-toolkit-ui/store');
    const { ask, selectVideoSubTab, showPresentation } = await import(
      '../src/admin-toolkit-ui/actions'
    );
    selectVideoSubTab('live');
    ask('revoke');
    showPresentation();
    expect(state.videoControl).toMatchObject({ selectedTab: 'dcl-cast', ask: undefined });
    expect(state.panelOpen).toBe(true);
  });
});
