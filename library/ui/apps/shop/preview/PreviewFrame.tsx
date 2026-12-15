// The Shop's avatars in the wearable-preview iframe, the page decentraland.org's Shop and Sites' creators preview also
// embed, or in the Bevy avatar preview Sites serves at /avatar-preview/, which speaks the same protocol. Its options
// travel in the URL it mounts with, and later changes as `update` messages (the @dcl/schemas preview protocol), so a
// change of view or of items reloads the scene in place instead of the iframe.

import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";

import styles from "./PreviewFrame.module.css";

const MAINNET_PREVIEW = "https://wearable-preview.decentraland.org";
const TESTNET_PREVIEW = "https://wearable-preview.decentraland.zone";

export type PreviewRendererName = "unity" | "babylon" | "bevy";

export type PreviewFrameOptions = {
  urns: string[];
  /** Item definitions sent whole, for what the preview cannot name: a published emote (lib/emoteBase64). */
  base64s?: string[];
  profile?: string;
  bodyShape?: string;
  skin?: string;
  hair?: string;
  eyes?: string;
  type?: "avatar" | "wearable";
  emote?: string;
  disableBackground?: boolean;
  disableDefaultEmotes?: boolean;
  disableFadeEffect?: boolean;
  /** The camera's distance, as a percentage of the framed view (Babylon). */
  zoom?: number;
  /** Keeps the camera where `offsetY` and `zoomScale` put it instead of fitting it to each outfit (Babylon). */
  disableAutoCenter?: boolean;
  /** Moves the model up (positive) or down, in scene units (Babylon). */
  offsetY?: number;
  /** Scales the framed view about its centre: under 1 draws the model smaller (Babylon). */
  zoomScale?: number;
  wheelZoom?: number;
  wheelStart?: number;
  /** Hides the renderer's own controls (Unity's and Bevy's view switcher, emote and sound buttons); Babylon draws none. */
  hideControls?: boolean;
  unity?: boolean;
  /**
   * The Bevy avatar preview (rendering/avatar-preview), from this site's /avatar-preview/ in place of wearable-preview.
   * It reads the same options, Unity's mode among them; this one only picks the page and is not sent.
   */
  bevy?: boolean;
  /** Unity's mode: `marketplace` for an item on an avatar, `builder` for a mannequin dressed in a set of items. */
  unityMode?: "marketplace" | "builder";
};

// The option each prop travels as in the URL, where its name differs (decentraland-ui2's WearablePreview).
const PARAM_NAMES: Record<string, string> = { urns: "urn", base64s: "base64", unityMode: "mode" };

/**
 * How long Unity may go without drawing or failing before the page falls back to Babylon: when it cannot read its config
 * it shows the error on its own canvas and tells the page nothing. The three.js preview it replaced allowed a load the
 * same 45 seconds.
 */
export const UNITY_LOAD_TIMEOUT_MS = 45_000;

const onTestnet = (urns: string[]) => urns.some((urn) => /^urn:decentraland:(amoy|sepolia|mumbai|goerli):/i.test(urn));

/** The preview that resolves these items: a testnet item is only on the testnet peers the .zone preview reads. */
export function previewBase(urns: string[]): string {
  return onTestnet(urns) ? TESTNET_PREVIEW : MAINNET_PREVIEW;
}

/** The Bevy avatar preview, from the site serving this page (Sites, through the gateway's /avatar-preview route). */
export function bevyPreviewBase(): string {
  return `${window.location.origin}/avatar-preview`;
}

/** The page these options mount: Bevy's when asked for, otherwise the wearable-preview that resolves their items. */
function baseFor(options: PreviewFrameOptions): string {
  return options.bevy === true ? bevyPreviewBase() : previewBase(options.urns);
}

export function previewUrl(base: string, options: PreviewFrameOptions): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(options)) {
    if (key === "bevy" || value === undefined || value === null || value === "") continue;
    for (const item of Array.isArray(value) ? value : [value]) params.append(PARAM_NAMES[key] ?? key, String(item));
  }
  // Testnet items on testnet peers: the .zone wearable-preview, or the Bevy page told so.
  if (base === TESTNET_PREVIEW || (base !== MAINNET_PREVIEW && onTestnet(options.urns))) params.set("env", "dev");
  return `${base}/?${params}`;
}

// The renderer and its mode are picked once, from the mount URL; a different one mounts again. An update never carries
// them: Unity has no mapping for `unity` there, and logs each one it is sent.
const RENDERER_KEYS = ["unity", "bevy", "unityMode"] as const;

/**
 * Whether the mounted preview answers every reload, a superseded one included, so that its scenes go one at a time.
 * Unity does. So does Bevy: each update starts a reload of its own and none is called off, so the engine's `load` for an
 * earlier scene can come after a later one was sent. Babylon drops the superseded answer itself.
 */
const answersEveryReload = (options: PreviewFrameOptions) => options.unity === true || options.bevy === true;

// The options Unity applies from an update (wearable-preview@6f1e470 src/lib/unity/messages.ts: PROPERTY_METHOD_MAP and
// SPECIAL_PROPERTIES). Any other, `disableFadeEffect` among them, reaches Unity only through the mount URL: sent in an
// update it is logged as unmapped, and a change to it mounts again.
const UNITY_UPDATE_KEYS = new Set(["urns", "base64s", "profile", "bodyShape", "skin", "hair", "eyes", "type", "emote", "disableBackground", "disableDefaultEmotes", "wheelZoom", "wheelStart"]);

type Mount = { n: number; base: string; src: string; options: PreviewFrameOptions; serialized: string };

function mountWith(n: number, options: PreviewFrameOptions): Mount {
  const base = baseFor(options);
  return { n, base, src: previewUrl(base, options), options, serialized: JSON.stringify(options) };
}

const isSet = (value: unknown) => value !== undefined && value !== null && value !== "";

/**
 * Whether these options can reach the mounted preview as an update, or need a new mount: another preview origin, another
 * renderer, or, under Unity, an option it holds that they leave unset. Unity applies an update key by key and skips an
 * unset one, so the option would keep its old value there (Babylon takes the update whole).
 */
function needsMount(mount: Mount, held: ReadonlySet<string>, options: PreviewFrameOptions): boolean {
  if (baseFor(options) !== mount.base || onTestnet(options.urns) !== onTestnet(mount.options.urns)) return true;
  if (RENDERER_KEYS.some((key) => options[key] !== mount.options[key])) return true;
  if (mount.options.unity !== true) return false;
  const value = (from: PreviewFrameOptions, key: string) => (isSet(from[key as keyof PreviewFrameOptions]) ? JSON.stringify(from[key as keyof PreviewFrameOptions]) : undefined);
  const mountOnly = new Set([...Object.keys(mount.options), ...Object.keys(options)].filter((key) => !UNITY_UPDATE_KEYS.has(key) && !(RENDERER_KEYS as readonly string[]).includes(key)));
  if ([...mountOnly].some((key) => value(options, key) !== value(mount.options, key))) return true;
  return [...held].some((key) => !isSet(options[key as keyof PreviewFrameOptions]));
}

function setKeys(options: PreviewFrameOptions): Set<string> {
  return new Set(Object.entries(options).flatMap(([key, value]) => (isSet(value) ? [key] : [])));
}

/**
 * The update for these options. Babylon lays an update over the mount URL's options, so a key the URL set and these
 * options leave unset goes as an own property holding undefined (postMessage keeps it): left out, the URL's value would
 * come back. Bevy also lays each update whole over the URL's options (preview.js: `state.overrides`); every key it
 * holds goes that way, a superset of the URL's keys. Unity skips such a key, which needsMount has already ruled out.
 */
function updateFor(mount: Mount, held: ReadonlySet<string>, options: PreviewFrameOptions): Record<string, unknown> {
  const update: Record<string, unknown> = {};
  for (const key of mount.options.bevy === true ? held : setKeys(mount.options)) update[key] = undefined;
  Object.assign(update, options);
  for (const key of RENDERER_KEYS) delete update[key];
  if (mount.options.unity === true) for (const key of Object.keys(update)) if (!UNITY_UPDATE_KEYS.has(key)) delete update[key];
  return update;
}

/**
 * How long an update under Unity (or Bevy, answersEveryReload) waits for the answer to the scene before it. Unity
 * answers every reload with a `load`, a superseded one included (Babylon drops those itself), so it is sent one scene at a
 * time to tell which scene an answer is for. A slow scene should not hold the next one for long: past this the next one mounts a fresh iframe instead, whose
 * answers cannot be confused with the retired one's. (A change only to the camera reloads nothing and gets no answer, so
 * the change after it mounts again too; the Shop makes none.)
 */
export const UNITY_ANSWER_WAIT_MS = 3_000;

/**
 * What one mounted iframe has said and been told. A new mount starts a new one, so the retired iframe's are dropped.
 * `awaiting`: the options of the scene Unity is drawing and has not answered for, sent at `sentAt`. `engineUp`: the Bevy
 * page posted `started` before its first answer, so its engine can render.
 */
type Live = { n: number; ready: boolean; answered: boolean; engineUp: boolean; delivered: string; held: Set<string>; awaiting: string | null; sentAt: number };

const liveFor = (n: number, serialized: string, options: PreviewFrameOptions): Live => ({
  n,
  ready: false,
  answered: false,
  engineUp: false,
  delivered: serialized,
  held: setKeys(options),
  awaiting: serialized,
  sentAt: performance.now(),
});

// A product change remounts the purchase UI. Keep only a finished Bevy frame across
// that transition. The host belongs to the detail route and goes away on exit.
const HANDOFF_MS = 500;
const MAX_SCENES_PER_FRAME = 8;

type Parked = {
  node: HTMLIFrameElement;
  mount: Mount;
  held: Set<string>;
  account: string | null;
  scenes: number;
  timer: number;
};
type Handoff = { host: RefObject<HTMLDivElement | null>; parked?: Parked };
const DetailFrame = createContext<RefObject<Handoff> | null>(null);

export function ItemPreviewSession({ children }: { children: ReactNode }) {
  const host = useRef<HTMLDivElement>(null);
  const session = useRef<Handoff>({ host });
  return (
    <DetailFrame.Provider value={session}>
      <div ref={host} className={styles.parking} inert aria-hidden="true" />
      {children}
    </DetailFrame.Provider>
  );
}

type Props = {
  detailAccount?: string | null;
  options: PreviewFrameOptions;
  /** Each change after the first plays the emote again, through the preview's controller. */
  replay?: number;
  /**
   * How long a mount may go without its first `load` or `error` before it counts as failed. The preview does not always
   * say: Unity whose config cannot be read shows the error on its own canvas and posts nothing. Only the mount's first
   * answer is timed, not the reload an update starts, and only while the page is visible: a hidden tab runs no animation
   * frames, so the preview cannot draw there.
   */
  loadTimeoutMs?: number;
  onLoad: (renderer: PreviewRendererName | undefined) => void;
  /**
   * The mount failed, or a scene it was sent did. `{ contentError: true }`: the Bevy page said its engine was up
   * (`started`) and this error, not marked `fatal`, is its first answer, so the renderer works and the first scene's
   * content could not be drawn (a model that fails to load, a profile lookup that fails). No second argument otherwise:
   * an error with no `started` before it or marked `fatal` (a failed start), an error after a `load`, the load timeout.
   */
  onError: (message: string, detail?: { contentError: true }) => void;
  /**
   * The frame put a fresh iframe in place of its own: for a change an update cannot carry, a Unity scene that answered too
   * late, or Unity booting again. Nothing is drawn in it yet, whatever the options.
   */
  onReplaced?: () => void;
  /**
   * Ambient playback, as decentraland.org's home page promo tiles run it (shop@32377959 LivePromo's PreviewTuning): once a
   * scene has drawn its sound is off, and its emote plays again each time it ends, through the preview's controller.
   */
  ambient?: boolean;
  /**
   * Keeps the iframe invisible (and still drawing: transparent, not hidden, so the browser doesn't throttle it), for a
   * stage that shows nothing until the scene has drawn. Clearing it fades the scene in.
   */
  concealed?: boolean;
};

export default function PreviewFrame({ detailAccount, options, replay = 0, loadTimeoutMs, onLoad, onError, onReplaced, ambient = false, concealed = false }: Props) {
  const frame = useRef<HTMLIFrameElement | null>(null);
  const slot = useRef<HTMLDivElement>(null);
  const session = useContext(DetailFrame);
  // Moving an iframe with appendChild would restart its browsing context.
  const handoff = options.bevy && detailAccount !== undefined && typeof Element !== "undefined" && typeof Element.prototype.moveBefore === "function"
    ? session
    : null;
  const drawn = useRef(false);
  const serialized = JSON.stringify(options);
  // The iframe keeps the URL it mounted with: a new `src` reloads the whole preview, not only its scene. It mounts again
  // only for a change an update cannot carry (needsMount).
  const [mount, setMount] = useState(() => mountWith(0, options));
  const origin = new URL(mount.base).origin;
  // `held`: the options a Unity or Bevy preview holds a value for, the mount URL's plus every one an update has set since.
  const live = useRef<Live>(liveFor(0, serialized, options));
  // The options the page shows now: an answer counts only for them.
  const latest = useRef(serialized);
  latest.current = serialized;
  const latestOptions = useRef(options);
  latestOptions.current = options;
  const callbacks = useRef({ onLoad, onError, onReplaced, ambient });
  callbacks.current = { onLoad, onError, onReplaced, ambient };
  const retry = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(retry.current), []);

  const post = (type: string, payload: unknown) => frame.current?.contentWindow?.postMessage({ type, payload }, origin);
  const requests = useRef(0);
  const control = (method: string) => post("controller_request", { id: `shop-preview-${method}-${++requests.current}`, namespace: "emote", method, params: [] });
  const push = useRef(() => undefined as void);
  push.current = () => {
    const now = live.current;
    if (now.n !== mount.n || now.delivered === serialized) return;
    if (needsMount(mount, now.held, options)) {
      // The iframe retires here, not when React replaces it: nothing it says from now on is the new mount's.
      live.current = liveFor(mount.n + 1, serialized, options);
      setMount(mountWith(mount.n + 1, options));
      return;
    }
    if (!now.ready) return;
    if (answersEveryReload(mount.options) && now.awaiting !== null) {
      // Unity applies no update before its first scene has loaded, so until that scene answers (or the load timeout
      // gives up on it) an update waits for it however long it takes. Bevy would take one, but its answer could not be
      // told from the first scene's.
      if (!now.answered) return;
      const waited = performance.now() - now.sentAt;
      if (waited < UNITY_ANSWER_WAIT_MS) {
        // Sent once the scene before it answers, or once the wait is over.
        window.clearTimeout(retry.current);
        retry.current = window.setTimeout(() => push.current(), UNITY_ANSWER_WAIT_MS - waited);
        return;
      }
      // The scene it is drawing may still answer, for options the page has left: these go to a fresh iframe instead.
      live.current = liveFor(mount.n + 1, serialized, options);
      setMount(mountWith(mount.n + 1, options));
      return;
    }
    now.delivered = serialized;
    now.awaiting = serialized;
    now.sentAt = performance.now();
    const update = updateFor(mount, now.held, options);
    for (const key of setKeys(update as PreviewFrameOptions)) now.held.add(key);
    post("update", { options: update });
  };

  useLayoutEffect(() => {
    const target = slot.current;
    if (!target || !handoff || detailAccount === undefined) return;
    const stash = handoff.current;
    const previous = stash.parked;
    stash.parked = undefined;
    if (previous) window.clearTimeout(previous.timer);
    let node: HTMLIFrameElement;
    let scenes = 1;
    drawn.current = false;
    // React can reconnect this layout effect with its refs intact after hiding
    // a product. Neither a new boot nor a reused frame has answered this load.
    live.current = liveFor(mount.n, mount.serialized, mount.options);
    if (previous && previous.account === detailAccount && previous.node.isConnected && !needsMount(previous.mount, previous.held, mount.options)) {
      node = previous.node;
      target.moveBefore(node, null);
      scenes = previous.scenes + 1;
      // The URL still describes the first item. Clear every option held since then.
      const now = live.current;
      now.ready = true;
      now.engineUp = true;
      const update = updateFor(previous.mount, previous.held, mount.options);
      for (const key of previous.held) now.held.add(key);
      node.contentWindow?.postMessage({ type: "update", payload: { options: update } }, origin);
    } else {
      previous?.node.remove();
      node = document.createElement("iframe");
      node.className = styles.frame ?? "";
      node.title = "3D preview";
      node.allow = "autoplay";
      node.src = mount.src;
      target.append(node);
    }
    frame.current = node;
    return () => {
      frame.current = null;
      const host = stash.host.current;
      // Bound retained engine assets even on a long run through the carousel.
      if (!host?.isConnected || !node.isConnected || !drawn.current || live.current.awaiting !== null || scenes >= MAX_SCENES_PER_FRAME) {
        node.remove();
        return;
      }
      // Stop any audio while the next product resolves. Its emote starts unpaused.
      node.contentWindow?.postMessage({ type: "controller_request", payload: { id: "shop-handoff", namespace: "emote", method: "pause", params: [] } }, origin);
      if (stash.parked) {
        window.clearTimeout(stash.parked.timer);
        stash.parked.node.remove();
      }
      // WebGPU can draw between products. A display:none host would give it a zero-sized viewport.
      const { width, height } = node.getBoundingClientRect();
      host.style.width = `${width}px`;
      host.style.height = `${height}px`;
      host.moveBefore(node, null);
      const timer = window.setTimeout(() => {
        if (stash.parked?.node === node) {
          stash.parked = undefined;
          node.remove();
        }
      }, HANDOFF_MS);
      stash.parked = { node, mount, held: live.current.held, account: detailAccount, scenes, timer };
    };
  }, [handoff, mount, origin, detailAccount]);

  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      // Another preview on the page speaks the same protocol: only this iframe's messages count.
      const now = live.current;
      if (now.n !== mount.n || event.source !== frame.current?.contentWindow || event.origin !== origin) return;
      const { type, payload } = (event.data ?? {}) as { type?: string; payload?: { renderer?: string; message?: string; type?: string; fatal?: boolean } };
      if (type === "emote_event") {
        if (callbacks.current.ambient && payload?.type === "animation_end") control("play");
      } else if (type === "started") {
        // The Bevy page's engine can render: an error from here to the first `load` is about the content. It draws
        // nothing itself, and counts once, before any answer.
        if (mount.options.bevy === true && !now.answered) now.engineUp = true;
      } else if (type === "ready" && now.ready && answersEveryReload(mount.options)) {
        // Unity booting again has lost its scene, and its answer to the first one belongs to the boot before: a fresh
        // iframe with the current options starts over, with a deadline of its own.
        live.current = liveFor(mount.n + 1, latest.current, latestOptions.current);
        setMount(mountWith(mount.n + 1, latestOptions.current));
      } else if (type === "ready") {
        // Every boot, the first or (under Babylon) a reload of the frame, starts again from the URL: what it has lost goes
        // again. What it draws first is the mount URL's scene.
        now.ready = true;
        now.delivered = mount.serialized;
        now.held = setKeys(mount.options);
        now.awaiting = mount.serialized;
        now.sentAt = performance.now();
        push.current();
      } else if (type === "load" || type === "error") {
        drawn.current = type === "load";
        const first = !now.answered;
        now.answered = true;
        // Under Unity or Bevy an answer is for the scene it was drawing; one for options the page has moved on from is not
        // the page's. Babylon answers only for the scene it was last sent (Preview.tsx drops a superseded one).
        const answeredFor = now.awaiting;
        now.awaiting = null;
        // Except a failed first scene: a renderer that could not start applies no update after it, whatever options it was
        // for. A Bevy page that said `started` did start: its first error is about that scene's content, unless the page
        // marks it `fatal` (its renderer died).
        const contentError = type === "error" && first && now.engineUp && payload?.fatal !== true;
        const failedToStart = type === "error" && first && !contentError;
        if (mount.options.bevy === true && type === "error" && !failedToStart && answeredFor !== null && answeredFor !== latest.current) {
          // Bevy's error names no scene, and its renderer dying says so the same way: whatever it was, the options the
          // page has now go to a fresh iframe, with a deadline of its own, rather than to one that may be dead.
          live.current = liveFor(mount.n + 1, latest.current, latestOptions.current);
          setMount(mountWith(mount.n + 1, latestOptions.current));
          return;
        }
        if (!answersEveryReload(mount.options) || answeredFor === null || answeredFor === latest.current || failedToStart) {
          if (type === "load") {
            if (callbacks.current.ambient) control("disableSound");
            const renderer = payload?.renderer;
            callbacks.current.onLoad(renderer === "unity" || renderer === "babylon" || renderer === "bevy" ? renderer : undefined);
          } else if (contentError) callbacks.current.onError(payload?.message ?? "", { contentError: true });
          else callbacks.current.onError(payload?.message ?? "");
        }
        if (!(answersEveryReload(mount.options) && failedToStart)) push.current();
      }
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [origin, mount]);

  useEffect(() => {
    if (loadTimeoutMs === undefined) return;
    // The visible time left, and whether the timeout has run: a page hidden just as the time ran out, before the
    // timeout could run, still has it to run (at once) when it is shown again; one that has run never runs again.
    // Visible time is measured on the monotonic clock, so a change to the wall clock neither spends nor extends it.
    let left = loadTimeoutMs;
    let expired = false;
    let since = 0;
    let timer: number | undefined;
    const expire = () => {
      timer = undefined;
      expired = true;
      const now = live.current;
      if (now.n === mount.n && !now.answered) callbacks.current.onError("The preview did not load in time.");
    };
    const run = () => {
      since = performance.now();
      timer = window.setTimeout(expire, left);
    };
    const pause = () => {
      window.clearTimeout(timer);
      timer = undefined;
      left = Math.max(0, left - (performance.now() - since));
    };
    const onVisibility = () => {
      if (document.hidden) {
        if (timer !== undefined) pause();
      } else if (timer === undefined && !expired) run();
    };
    if (!document.hidden) run();
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      window.clearTimeout(timer);
    };
  }, [mount, loadTimeoutMs]);

  useEffect(() => {
    push.current();
  }, [serialized]);

  useEffect(() => {
    if (mount.n > 0) callbacks.current.onReplaced?.();
  }, [mount.n]);

  const played = useRef(replay);
  useEffect(() => {
    if (replay === played.current) return;
    played.current = replay;
    if (live.current.n === mount.n && live.current.ready) control("play");
  }, [replay]);

  if (handoff) return <div ref={slot} className={styles.slot} />;
  return (
    <iframe
      key={mount.n}
      ref={frame}
      className={styles.frame}
      src={mount.src}
      allow="autoplay"
      title="3D preview"
      data-concealed={concealed || undefined}
    />
  );
}
