// @vitest-environment jsdom
import { afterEach, beforeEach, expect, onTestFinished, test, vi } from "vitest";
import * as THREE from "three";

type RenderSample = { visible: boolean; hipsY: number | null };
type FakeRenderer = { loop: (() => void) | null; lastScene: THREE.Object3D | null; camera: THREE.PerspectiveCamera | null };
const rendererInstances: FakeRenderer[] = [];
const renders: RenderSample[] = [];
const loads: string[] = [];
const loadManagers = new Map<string, THREE.LoadingManager | undefined>();
const deferred = new Map<string, () => void>();
let autoResolve = true;
let tinyBindPose = false;

const BODY = "urn:decentraland:off-chain:base-avatars:BaseMale";
const FEMALE = "urn:decentraland:off-chain:base-avatars:BaseFemale";
const HAT1 = "urn:decentraland:matic:collections-v2:0xhat:1";
const HAT2 = "urn:decentraland:matic:collections-v2:0xhat:2";
const HAT3 = "urn:decentraland:matic:collections-v2:0xhat:3";
const HAT4 = "urn:decentraland:matic:collections-v2:0xhat:4";
const HAT5 = "urn:decentraland:matic:collections-v2:0xhat:5";
const HAT6 = "urn:decentraland:matic:collections-v2:0xhat:6";
const EMOTE = "urn:decentraland:matic:collections-v2:0xemote:0";

const contentUrl = (pointer: string) =>
  `${window.location.origin}/content/contents/h_${pointer.toLowerCase()}`;
const partName = (pointer: string) => `part:${pointer.toLowerCase()}`;

vi.mock("three", async (importOriginal) => {
  const actual = await importOriginal<typeof import("three")>();
  class FakeWebGLRenderer implements FakeRenderer {
    domElement = document.createElement("canvas");
    outputColorSpace = actual.SRGBColorSpace;
    loop: (() => void) | null = null;
    lastScene: THREE.Object3D | null = null;
    camera: THREE.PerspectiveCamera | null = null;
    constructor() {
      rendererInstances.push(this);
    }
    setPixelRatio() {}
    setClearColor() {}
    setSize() {}
    setAnimationLoop(cb: (() => void) | null) {
      this.loop = cb;
    }
    render(scene: THREE.Object3D, camera: THREE.PerspectiveCamera) {
      this.lastScene = scene;
      this.camera = camera;
      const group = scene.getObjectByName("avatar");
      const hips = scene.getObjectByName("Avatar_Hips");
      renders.push({
        visible: Boolean(scene.visible && group?.visible),
        hipsY: hips ? hips.position.y : null,
      });
    }
    dispose() {}
    forceContextLoss() {}
  }
  return { ...actual, WebGLRenderer: FakeWebGLRenderer };
});

vi.mock("three/examples/jsm/loaders/GLTFLoader.js", () => {
  const idleClip = () =>
    new THREE.AnimationClip("idle", 1, [
      new THREE.VectorKeyframeTrack("Avatar_Hips.position", [0, 1], [0, 1, 0, 0, 1, 0]),
      new THREE.VectorKeyframeTrack("Avatar_Hips.scale", [0, 1], [1, 1, 1, 1, 1, 1]),
    ]);
  const strayClip = () =>
    new THREE.AnimationClip("wave", 1, [
      new THREE.VectorKeyframeTrack("Somebody_Else.position", [0, 1], [0, 5, 0, 0, 5, 0]),
    ]);
  const fakePart = (pointer: string) => {
    const g = new THREE.Group();
    g.name = `part:${pointer}`;
    const hips = new THREE.Object3D();
    hips.name = "Avatar_Hips";
    if (tinyBindPose) hips.scale.setScalar(0.01);
    g.add(hips);
    const mesh = new THREE.Mesh(
      new THREE.BoxGeometry(0.5, 1.8, 0.3),
      new THREE.MeshStandardMaterial({ name: "skin" }),
    );
    mesh.name = pointer === BODY.toLowerCase() ? "ubody_basemesh" : `m_${pointer}`;
    hips.add(mesh);
    return g;
  };
  class FakeGLTFLoader {
    constructor(private manager?: THREE.LoadingManager) {}
    loadAsync(url: string) {
      loads.push(url);
      loadManagers.set(url, this.manager);
      const emoteFile = () => {
        const scene = new THREE.Group();
        const mic = new THREE.Mesh(new THREE.BoxGeometry(0.1, 0.3, 0.1), new THREE.MeshStandardMaterial());
        mic.name = "Prop_Mic";
        scene.add(mic);
        const dance = new THREE.AnimationClip("dance", 2, [
          new THREE.VectorKeyframeTrack("Avatar_Hips.position", [0, 2], [0, 1, 0, 0, 1, 0]),
        ]);
        return { scene, animations: [dance] };
      };
      const gltf = url.includes(`h_${EMOTE.toLowerCase()}`)
        ? emoteFile()
        : url.includes("idle.glb")
        ? { scene: new THREE.Group(), animations: [idleClip()] }
        : url.includes("wave.glb")
          ? { scene: new THREE.Group(), animations: [strayClip()] }
          : { scene: fakePart(url.split("h_").pop() ?? ""), animations: [] };
      if (autoResolve) return Promise.resolve(gltf);
      return new Promise((resolve) => deferred.set(url, () => resolve(gltf)));
    }
  }
  return { GLTFLoader: FakeGLTFLoader };
});

const { createAvatarScene, OUTFIT_SWAP_DEBOUNCE_MS } = await import("./avatar");

function entityFor(pointer: string) {
  const p = pointer.toLowerCase();
  if (p === EMOTE.toLowerCase()) {
    return {
      pointers: [p],
      content: [{ file: "dance.glb", hash: `h_${p}` }],
      metadata: { emoteDataADR74: { category: "dance", loop: true, representations: [{ bodyShapes: [BODY], mainFile: "dance.glb" }] } },
    };
  }
  return {
    pointers: [p],
    content: [{ file: "model.glb", hash: `h_${p}` }],
    metadata: {
      data: {
        category: [BODY, FEMALE].some(body => body.toLowerCase() === p) ? "body_shape" : "hat",
        representations: [{ bodyShapes: [BODY], mainFile: "model.glb" }],
      },
    },
  };
}

const resolveLoad = (url: string) => {
  const fn = deferred.get(url);
  if (!fn) throw new Error(`no pending load for ${url}`);
  deferred.delete(url);
  fn();
};
const neverShowedBindPose = () => renders.every((r) => !r.visible || r.hipsY === 1);

beforeEach(() => {
  rendererInstances.length = 0;
  renders.length = 0;
  loads.length = 0;
  loadManagers.clear();
  deferred.clear();
  autoResolve = true;
  tinyBindPose = false;
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    addListener: vi.fn(),
    removeListener: vi.fn(),
    dispatchEvent: vi.fn(),
  })) as unknown as typeof window.matchMedia;
  globalThis.fetch = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
    const body = JSON.parse(String(init?.body ?? "{}")) as { pointers?: string[] };
    return { ok: true, json: async () => (body.pointers ?? []).map(entityFor) } as Response;
  }) as unknown as typeof fetch;
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function mount(urns: string[], emote = "idle") {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const onStatus = vi.fn();
  const scene = createAvatarScene(container, { body: BODY, urns, emote, onStatus });
  const renderer = rendererInstances.at(-1)!;
  const mountedParts = () => {
    renderer.loop!();
    const group = renderer.lastScene?.getObjectByName("avatar");
    return (group?.children ?? []).map((c) => c.name);
  };
  const partObject = (pointer: string) =>
    renderer.lastScene?.getObjectByName(partName(pointer)) ?? null;
  return { container, scene, onStatus, renderer, mountedParts, partObject };
}

test("initial load: no frame shows the avatar before the idle clip is bound (no bind pose)", async () => {
  autoResolve = false;
  const { container, scene, onStatus, renderer } = mount([HAT1]);
  await vi.waitFor(() => {
    expect(loads).toContain(contentUrl(BODY));
    expect(loads).toContain(contentUrl(HAT1));
  }, { timeout: 10_000 });

  renderer.loop!();
  expect(renders.at(-1)).toEqual({ visible: false, hipsY: null });

  const idleUrl = loads.find((u) => u.includes("idle.glb"));
  expect(idleUrl).toBeTruthy();
  resolveLoad(contentUrl(BODY));
  resolveLoad(contentUrl(HAT1));
  await vi.waitFor(() => {
    renderer.loop!();
    expect(renders.at(-1)).toEqual({ visible: false, hipsY: 0 });
  }, { timeout: 10_000 });
  expect(onStatus).not.toHaveBeenCalledWith("ready");

  resolveLoad(idleUrl!);
  await vi.waitFor(() => expect(onStatus).toHaveBeenCalledWith("ready"), { timeout: 10_000 });
  renderer.loop!();
  expect(renders.at(-1)).toEqual({ visible: true, hipsY: 1 });
  expect(onStatus).toHaveBeenLastCalledWith("ready");
  expect(neverShowedBindPose()).toBe(true);

  scene.dispose();
  container.remove();
});

test("initial load: the first emote's file loads beside the parts, and the emote lookup shares their entity request", async () => {
  autoResolve = false;
  const HAT7 = "urn:decentraland:matic:collections-v2:0xhat:7";
  const { container, scene, onStatus } = mount([HAT7]);
  await vi.waitFor(() => {
    expect(loads).toContain(contentUrl(HAT7));
    expect(loads.some((u) => u.includes("idle.glb"))).toBe(true);
  }, { timeout: 10_000 });
  const reads = vi.mocked(fetch).mock.calls.filter(([, init]) => String(init?.body).includes("0xhat:7"));
  expect(reads).toHaveLength(1);

  for (const url of [...deferred.keys()]) resolveLoad(url);
  await vi.waitFor(() => expect(onStatus).toHaveBeenCalledWith("ready"), { timeout: 10_000 });

  scene.dispose();
  container.remove();
});

test("swaps keep the loaded body, load only the changed wearable, reuse the cache on the way back, and a fast sweep loads only the final target with superseded loads never mounting", async () => {
  const { container, scene, onStatus, mountedParts, partObject } = mount([HAT1]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT1)]);
  const body = partObject(BODY);
  const hat1 = partObject(HAT1);

  loads.length = 0;
  await scene.setOutfit({ body: BODY, urns: [HAT2] });
  expect(loads).toEqual([contentUrl(HAT2)]);
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT2)]);
  expect(partObject(BODY)).toBe(body);
  expect(partObject(HAT2)!.getObjectByName("Avatar_Hips")!.position.y).toBe(1);
  expect(onStatus).toHaveBeenLastCalledWith("ready");

  loads.length = 0;
  await scene.setOutfit({ body: BODY, urns: [HAT1] });
  expect(loads).toEqual([]);
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT1)]);
  expect(partObject(HAT1)).toBe(hat1);
  expect(onStatus.mock.calls.filter(([s]) => s === "loading")).toHaveLength(1);

  loads.length = 0;
  autoResolve = false;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  void scene.setOutfit({ body: BODY, urns: [HAT2] });
  void scene.setOutfit({ body: BODY, urns: [HAT3] });
  const p4 = scene.setOutfit({ body: BODY, urns: [HAT4] });
  await vi.advanceTimersByTimeAsync(OUTFIT_SWAP_DEBOUNCE_MS);
  expect(loads).toEqual([contentUrl(HAT4)]);

  const p5 = scene.setOutfit({ body: BODY, urns: [HAT5] });
  await vi.advanceTimersByTimeAsync(OUTFIT_SWAP_DEBOUNCE_MS);
  expect(loads).toEqual([contentUrl(HAT4), contentUrl(HAT5)]);

  resolveLoad(contentUrl(HAT4));
  await p4;
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT1)]);

  resolveLoad(contentUrl(HAT5));
  await p5;
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT5)]);
  expect(neverShowedBindPose()).toBe(true);

  scene.dispose();
  container.remove();
});

test("an initial-load failure is recovered by the next outfit swap on the same scene", async () => {
  vi.spyOn(console, "error").mockImplementation(() => {});
  const fetchOk = globalThis.fetch;
  globalThis.fetch = vi.fn(
    async () => ({ ok: false, status: 503, json: async () => [] }) as unknown as Response,
  ) as unknown as typeof fetch;
  const { container, scene, onStatus, renderer, mountedParts } = mount([HAT6]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("error"));
  renderer.loop!();
  expect(renders.at(-1)).toEqual({ visible: false, hipsY: null });

  globalThis.fetch = fetchOk;
  loads.length = 0;
  await scene.setOutfit({ body: BODY, urns: [HAT6] });
  expect(onStatus.mock.calls.map(([s]) => s)).toEqual(["loading", "error", "loading", "ready"]);
  expect(loads).toContain(contentUrl(BODY));
  expect(loads).toContain(contentUrl(HAT6));
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT6)]);
  renderer.loop!();
  expect(renders.at(-1)).toEqual({ visible: true, hipsY: 1 });
  expect(neverShowedBindPose()).toBe(true);

  scene.dispose();
  container.remove();
});

/** Pointers whose part files stall until their request aborts; a pointer only these tests resolve. */
function stallFiles(pointers: string[]) {
  const stalled: string[] = [];
  const entities = globalThis.fetch;
  globalThis.fetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    const path = String(url);
    if (pointers.some((p) => path.endsWith(`/content/contents/h_${p}`))) {
      stalled.push(path);
      return new Promise<Response>((_resolve, reject) =>
        init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError"))),
      );
    }
    return entities(url, init);
  }) as unknown as typeof fetch;
  return stalled;
}

/** `AbortSignal.timeout` on the (fakeable) timers, so a test that runs the clock out runs these out too. */
function timeoutsOnTheClock() {
  vi.spyOn(AbortSignal, "timeout").mockImplementation((ms: number) => {
    const controller = new AbortController();
    setTimeout(() => controller.abort(new DOMException("timed out", "TimeoutError")), ms);
    return controller.signal;
  });
}

/** Object URLs the scene makes from its held copies: jsdom has none. */
function heldObjectUrls() {
  let made = 0;
  const jsdomUrls = { createObjectURL: URL.createObjectURL, revokeObjectURL: URL.revokeObjectURL };
  Object.assign(URL, { createObjectURL: vi.fn(() => `blob:held/${made++}`), revokeObjectURL: vi.fn() });
  onTestFinished(() => {
    Object.assign(URL, jsdomUrls);
  });
}

test("a slow model still downloading after the wait is neither cut nor read again: its part draws from the held copy", async () => {
  heldObjectUrls();
  timeoutsOnTheClock();
  const SLOW = "urn:decentraland:matic:collections-v2:0xhat:9";
  let deliver: () => void = () => {};
  let request: RequestInit | undefined;
  const entities = globalThis.fetch;
  globalThis.fetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    const path = String(url);
    if (path.endsWith(`/content/contents/h_${SLOW}`)) {
      request = init;
      return new Promise<Response>((resolve) => {
        deliver = () => resolve({ ok: true, blob: async () => new Blob([path]) } as unknown as Response);
      });
    }
    return entities(url, init);
  }) as unknown as typeof fetch;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });

  const { container, scene, onStatus, mountedParts } = mount([SLOW]);
  await vi.waitFor(() => expect(request).toBeDefined());
  // Past the wait: the model is still on its way, and its download goes on.
  await vi.advanceTimersByTimeAsync(12_000);
  expect(request!.signal!.aborted).toBe(false);
  expect(loads).not.toContain(contentUrl(SLOW));

  deliver();
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"));
  expect(mountedParts()).toEqual([partName(BODY), partName(SLOW)]);
  expect(loadManagers.get(contentUrl(SLOW))?.resolveURL(contentUrl(SLOW))).toMatch(/^blob:held\//);

  scene.dispose();
  container.remove();
});

test("a model that stalls until the parts' timeout is not read again: no loader starts once its download ended", async () => {
  vi.spyOn(console, "warn").mockImplementation(() => {});
  timeoutsOnTheClock();
  const SLOW = "urn:decentraland:matic:collections-v2:0xhat:12";
  const stalled = stallFiles([SLOW]);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });

  const { container, scene, onStatus, mountedParts } = mount([SLOW]);
  await vi.waitFor(() => expect(stalled).toHaveLength(1));
  await vi.advanceTimersByTimeAsync(19_000);
  expect(loads).not.toContain(contentUrl(SLOW));
  // The parts' timeout ends the download and the part together: nothing reads the model again.
  await vi.advanceTimersByTimeAsync(1_000);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"));
  expect(mountedParts()).toEqual([partName(BODY)]);
  expect(loads).not.toContain(contentUrl(SLOW));
  expect(stalled).toHaveLength(1);

  scene.dispose();
  container.remove();
});

test("a listed file that stalls holds its part no longer than the wait: the loader gets it if the model uses it", async () => {
  heldObjectUrls();
  timeoutsOnTheClock();
  // A pointer no other test resolved: resolved entities are cached for the module's life.
  const HAT = "urn:decentraland:matic:collections-v2:0xhat:11";
  const hat = {
    pointers: [HAT],
    content: [
      { file: "model.glb", hash: `h_${HAT}` },
      { file: "unused.png", hash: `h_${HAT}_unused` },
    ],
    metadata: { data: { category: "hat", representations: [{ bodyShapes: [BODY], mainFile: "model.glb", contents: ["model.glb", "unused.png"] }] } },
  };
  const stalled: string[] = [];
  const entities = globalThis.fetch;
  globalThis.fetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    const path = String(url);
    if (path.endsWith(`/content/contents/h_${HAT}_unused`)) {
      stalled.push(path);
      return new Promise<Response>(() => {});
    }
    if (path.endsWith(`/content/contents/h_${HAT}`)) return { ok: true, blob: async () => new Blob([path]) } as unknown as Response;
    if (path.includes("/content/contents/")) return entities(url, init);
    const asked = (JSON.parse(String(init?.body ?? "{}")) as { pointers?: string[] }).pointers ?? [];
    return { ok: true, json: async () => asked.map((pointer) => (pointer === HAT ? hat : entityFor(pointer))) } as Response;
  }) as unknown as typeof fetch;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });

  const { container, scene, onStatus, mountedParts } = mount([HAT]);
  await vi.waitFor(() => expect(stalled).toHaveLength(1));
  expect(loads).not.toContain(contentUrl(HAT));
  await vi.advanceTimersByTimeAsync(10_000);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"));
  expect(mountedParts()).toEqual([partName(BODY), partName(HAT)]);
  const hatLoader = loadManagers.get(contentUrl(HAT));
  expect(hatLoader?.resolveURL(contentUrl(HAT))).toMatch(/^blob:held\//);
  // The stalled file has no held copy: the loader would read it from the peer.
  expect(hatLoader?.resolveURL(`${window.location.origin}/content/contents/unused.png`)).toBe(`${window.location.origin}/content/contents/h_${HAT}_unused`);

  scene.dispose();
  container.remove();
});

test("a facial texture whose download failed early and whose own read outlasts the bound costs only that feature, and is freed", async () => {
  vi.spyOn(console, "warn").mockImplementation(() => {});
  // Pointers no other test resolved: resolved entities are cached for the module's life.
  const FACE_BODY = "urn:decentraland:off-chain:base-avatars:basemale_face";
  const EYES = "urn:decentraland:matic:collections-v2:0xeyes:1";
  const eyes = {
    pointers: [EYES],
    content: ["eyes.png", "eyes_mask.png"].map((file) => ({ file, hash: `h_${EYES}_${file}` })),
    metadata: { data: { category: "eyes", representations: [{ bodyShapes: [FACE_BODY], mainFile: "eyes.png", contents: ["eyes.png", "eyes_mask.png"] }] } },
  };
  const body = { ...entityFor(FACE_BODY), metadata: { data: { category: "body_shape", representations: [{ bodyShapes: [FACE_BODY], mainFile: "model.glb" }] } } };
  // The eyes' downloads fail at once, with the wave still running: the loader reads them itself.
  const failed: string[] = [];
  globalThis.fetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    const path = String(url);
    if (path.includes(`/content/contents/h_${EYES}`)) {
      failed.push(path);
      return { ok: false, status: 503, body: null } as unknown as Response;
    }
    if (path.includes("/content/contents/")) return { ok: false, status: 404, body: null } as unknown as Response;
    const asked = (JSON.parse(String(init?.body ?? "{}")) as { pointers?: string[] }).pointers ?? [];
    return { ok: true, json: async () => asked.map((p) => (p === EYES ? eyes : p === FACE_BODY ? body : entityFor(p))) } as Response;
  }) as unknown as typeof fetch;
  // The loader's own reads of the eyes answer only after the feature's bound.
  const lateTextures: ((t: THREE.Texture) => void)[] = [];
  vi.spyOn(THREE.TextureLoader.prototype, "loadAsync").mockImplementation(() => new Promise<THREE.Texture>((resolve) => lateTextures.push(resolve)));

  // The feature's bound is a timer: faked from the start, so the test runs it out.
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const container = document.createElement("div");
  const onStatus = vi.fn();
  const scene = createAvatarScene(container, { body: FACE_BODY, urns: [EYES], emote: "idle", onStatus });
  await vi.waitFor(() => expect(failed).toHaveLength(2));
  await vi.waitFor(() => expect(lateTextures).toHaveLength(1));
  await vi.advanceTimersByTimeAsync(20_000);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"));
  const renderer = rendererInstances.at(-1)!;
  renderer.loop!();
  const group = renderer.lastScene?.getObjectByName("avatar");
  expect((group?.children ?? []).map((c) => c.name)).toEqual([partName(FACE_BODY)]);

  // The textures arrive after the feature gave up: nothing shows them, so they are freed.
  const late = [new THREE.Texture(), new THREE.Texture()];
  const freed = late.map((t) => vi.spyOn(t, "dispose"));
  lateTextures.shift()!(late[0]!);
  await vi.waitFor(() => expect(lateTextures).toHaveLength(1));
  lateTextures.shift()!(late[1]!);
  await vi.waitFor(() => expect(freed.every((f) => f.mock.calls.length === 1)).toBe(true));

  scene.dispose();
  container.remove();
});

test("a preview disposed while its files download loads none of those parts", async () => {
  vi.spyOn(console, "warn").mockImplementation(() => {});
  const SLOW = "urn:decentraland:matic:collections-v2:0xhat:10";
  const stalled = stallFiles([SLOW]);
  const { container, scene } = mount([SLOW]);
  await vi.waitFor(() => expect(stalled).toHaveLength(1));
  scene.dispose();
  await new Promise((settled) => setTimeout(settled, 20));
  expect(loads).not.toContain(contentUrl(SLOW));
  container.remove();
});

test("frames the posed avatar rather than its miniature bind pose", async () => {
  tinyBindPose = true;
  const { container, scene, onStatus, renderer } = mount([]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  renderer.loop!();
  expect(renderer.camera!.far).toBeGreaterThan(50);
  expect(renderer.camera!.position.length()).toBeGreaterThan(2);
  expect(neverShowedBindPose()).toBe(true);
  scene.dispose();
  container.remove();
});

test("a populated outfit restores visibility after an empty outfit hid the scene", async () => {
  const { container, scene, onStatus, renderer } = mount([HAT1]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  const fetchOk = globalThis.fetch;
  globalThis.fetch = vi.fn(async () => ({ ok: true, json: async () => [] }) as unknown as Response);
  await scene.setOutfit({ body: "urn:missing-body", urns: [] });
  expect(onStatus).toHaveBeenLastCalledWith("empty");
  renderer.loop!();
  expect(renders.at(-1)?.visible).toBe(false);
  globalThis.fetch = fetchOk;
  await scene.setOutfit({ body: BODY, urns: [HAT1] });
  expect(onStatus).toHaveBeenLastCalledWith("ready");
  renderer.loop!();
  expect(renders.at(-1)?.visible).toBe(true);
  scene.dispose();
  container.remove();
});

test("an emote whose tracks bind to nothing on this avatar falls back to the idle clip", async () => {
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  const { container, scene, onStatus, renderer } = mount([HAT1], "wave");
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  const wave = loads.find((u) => u.includes("wave.glb"));
  const idle = loads.find((u) => u.includes("idle.glb"));
  expect(wave).toBeTruthy();
  expect(idle).toBeTruthy();
  expect(loads.indexOf(idle!)).toBeGreaterThan(loads.indexOf(wave!));
  expect(warn).toHaveBeenCalled();
  renderer.loop!();
  expect(renders.at(-1)).toEqual({ visible: true, hipsY: 1 });
  expect(neverShowedBindPose()).toBe(true);
  scene.dispose();
  container.remove();
});

test("a setOutfit superseded inside the debounce window settles at once instead of hanging, and dispose settles a pending one", async () => {
  const { container, scene, onStatus } = mount([HAT1]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const settledNow = async (p: Promise<void>) => {
    let settled = false;
    void p.then(() => { settled = true; });
    await vi.advanceTimersByTimeAsync(0);
    return settled;
  };

  const superseded = scene.setOutfit({ body: BODY, urns: [HAT2] });
  const latest = scene.setOutfit({ body: BODY, urns: [HAT3] });
  expect(await settledNow(superseded)).toBe(true);
  await vi.advanceTimersByTimeAsync(OUTFIT_SWAP_DEBOUNCE_MS - 1);
  expect(await settledNow(latest)).toBe(false);
  await vi.advanceTimersByTimeAsync(1);
  await latest;
  expect(loads.filter((u) => u.includes("h_"))).not.toContain(contentUrl(HAT2));
  expect(loads).toContain(contentUrl(HAT3));

  const pending = scene.setOutfit({ body: BODY, urns: [HAT4] });
  scene.dispose();
  expect(await settledNow(pending)).toBe(true);
  expect(loads).not.toContain(contentUrl(HAT4));
  container.remove();
});

test("legacy body shapes in the wearable list never mount an overlapping body", async () => {
  const { container, scene, onStatus, mountedParts } = mount([FEMALE, HAT1]);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  expect(mountedParts()).toEqual(expect.arrayContaining([partName(BODY), partName(HAT1)]));
  expect(mountedParts()).not.toContain(partName(FEMALE));
  expect(loads).not.toContain(contentUrl(FEMALE));
  await scene.setOutfit({ body: FEMALE, urns: [BODY, HAT1] });
  expect(mountedParts()).toEqual(expect.arrayContaining([partName(FEMALE), partName(HAT1)]));
  expect(mountedParts()).not.toContain(partName(BODY));
  scene.dispose();
  container.remove();
});

test("with requireWearables, a body alone is empty: wearables this network cannot resolve leave nothing to show", async () => {
  // Only the body resolves, as for a promo's mainnet items on a testnet node. The item is one no other test resolved:
  // resolved entities are cached for the module's life.
  const UNRESOLVED = "urn:decentraland:matic:collections-v2:0xnotonthisnetwork:0";
  globalThis.fetch = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
    const body = JSON.parse(String(init?.body ?? "{}")) as { pointers?: string[] };
    return { ok: true, json: async () => (body.pointers ?? []).filter((p) => p.toLowerCase() === BODY.toLowerCase()).map(entityFor) } as Response;
  }) as unknown as typeof fetch;
  const strict = document.createElement("div");
  const strictStatus = vi.fn();
  const strictScene = createAvatarScene(strict, { body: BODY, urns: [UNRESOLVED], emote: "idle", onStatus: strictStatus, requireWearables: true });
  await vi.waitFor(() => expect(strictStatus).toHaveBeenLastCalledWith("empty"), { timeout: 10_000 });

  const plain = document.createElement("div");
  const plainStatus = vi.fn();
  const plainScene = createAvatarScene(plain, { body: BODY, urns: [UNRESOLVED], emote: "idle", onStatus: plainStatus });
  await vi.waitFor(() => expect(plainStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  strictScene.dispose();
  plainScene.dispose();
});

test("with requireWearables, a resolved wearable is ready", async () => {
  const { container } = mount([]);
  container.remove();
  const box = document.createElement("div");
  const onStatus = vi.fn();
  const scene = createAvatarScene(box, { body: BODY, urns: [HAT1], emote: "idle", onStatus, requireWearables: true });
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  scene.dispose();
});

test("an emote item among the urns drives the motion over the named emote, and brings its props", async () => {
  const { scene, onStatus, renderer } = mount([HAT1, EMOTE], "fashion");
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  // Its ADR-74 representation's main file, from the content server like a wearable's.
  expect(loads).toContain(contentUrl(EMOTE));
  expect(loads.some((url) => url.includes("fashion"))).toBe(false);
  renderer.loop!();
  expect(renderer.lastScene?.getObjectByName("avatar")?.getObjectByName("Prop_Mic")).toBeTruthy();
  scene.dispose();
});

test("without an emote item, the named emote plays and no props are added", async () => {
  const { scene, onStatus, renderer } = mount([HAT1], "fashion");
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  expect(loads.some((url) => url.includes("fashion"))).toBe(true);
  renderer.loop!();
  expect(renderer.lastScene?.getObjectByName("Prop_Mic")).toBeFalsy();
  scene.dispose();
});

test("an outfit swap that adds, then drops, an emote item replays the motion and its props", async () => {
  const { scene, onStatus, renderer } = mount([HAT1], "fashion");
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  const prop = () => {
    renderer.loop!();
    return renderer.lastScene?.getObjectByName("Prop_Mic") ?? null;
  };
  expect(prop()).toBeNull();
  await scene.setOutfit({ urns: [HAT1, EMOTE] });
  await vi.waitFor(() => expect(prop()).toBeTruthy(), { timeout: 10_000 });
  await scene.setOutfit({ urns: [HAT1] });
  await vi.waitFor(() => expect(prop()).toBeNull(), { timeout: 10_000 });
  scene.dispose();
});

test("a later named emote wins over an emote item still being looked up", async () => {
  const { scene, onStatus } = mount([HAT1], "idle");
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  autoResolve = false;
  const slow = scene.setEmote(EMOTE);
  const quick = scene.setEmote("wave");
  autoResolve = true;
  for (const url of [...deferred.keys()]) resolveLoad(url);
  await Promise.all([slow, quick]);
  // The item's file was never played: the call that came later claimed the motion first.
  expect(loads.filter((url) => url === contentUrl(EMOTE))).toHaveLength(0);
  scene.dispose();
});

test("every file of the parts downloads once, all when the entities arrive, and the loaders read the held copies", async () => {
  // Pointers no other test resolved: resolved entities are cached for the module's life.
  const HELD_BODY = "urn:decentraland:off-chain:base-avatars:basemale_held";
  const HAT8 = "urn:decentraland:matic:collections-v2:0xhat:8";
  const EYES = "urn:decentraland:matic:collections-v2:0xeyes:0";
  const held = (pointer: string) => {
    const category = pointer === HELD_BODY ? "body_shape" : pointer === EYES ? "eyes" : "hat";
    const files = category === "eyes" ? ["eyes.png", "eyes_mask.png"] : ["model.glb", "shared.png"];
    const content = [...files, "thumbnail.png"].map((file) => ({
      file,
      hash: file === "shared.png" ? "h_shared" : file === "model.glb" ? `h_${pointer}` : `h_${pointer}_${file}`,
    }));
    const representations = [{ bodyShapes: [HELD_BODY], mainFile: files[0], contents: files }];
    return { pointers: [pointer], content, metadata: { data: { category, representations } } };
  };
  const downloads: string[] = [];
  globalThis.fetch = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
    const path = String(url);
    if (path.includes("/content/contents/")) {
      downloads.push(path.split("/").pop() ?? "");
      return { ok: true, blob: async () => new Blob([path]) } as unknown as Response;
    }
    const body = JSON.parse(String(init?.body ?? "{}")) as { pointers?: string[] };
    const pointers = body.pointers ?? [];
    return { ok: true, json: async () => pointers.map((p) => ([HELD_BODY, HAT8, EYES].includes(p) ? held(p) : entityFor(p))) } as Response;
  }) as unknown as typeof fetch;
  let objectUrls = 0;
  const createObjectURL = vi.fn(() => `blob:held/${objectUrls++}`);
  const revokeObjectURL = vi.fn();
  const jsdomUrls = { createObjectURL: URL.createObjectURL, revokeObjectURL: URL.revokeObjectURL };
  Object.assign(URL, { createObjectURL, revokeObjectURL });
  onTestFinished(() => {
    Object.assign(URL, jsdomUrls);
  });
  const textureUrls: string[] = [];
  vi.spyOn(THREE.TextureLoader.prototype, "loadAsync").mockImplementation(async (url: string) => {
    textureUrls.push(url);
    return new THREE.Texture();
  });
  autoResolve = false;

  const container = document.createElement("div");
  const onStatus = vi.fn();
  const scene = createAvatarScene(container, { body: HELD_BODY, urns: [HAT8, EYES], emote: "idle", onStatus });
  await vi.waitFor(() => {
    expect(loads).toContain(contentUrl(HELD_BODY));
    expect(loads).toContain(contentUrl(HAT8));
  }, { timeout: 10_000 });

  // Before any GLB has parsed, every listed file is on its way, the shared texture once and no thumbnail.
  expect(downloads.sort()).toEqual(
    [`h_${HELD_BODY}`, `h_${HAT8}`, "h_shared", `h_${EYES}_eyes.png`, `h_${EYES}_eyes_mask.png`].sort(),
  );
  const hat = loadManagers.get(contentUrl(HAT8));
  expect(hat?.resolveURL(contentUrl(HAT8))).toMatch(/^blob:held\//);
  expect(hat?.resolveURL(`${window.location.origin}/content/contents/shared.png`)).toMatch(/^blob:held\//);
  expect(hat?.resolveURL("data:image/png;base64,AA")).toBe("data:image/png;base64,AA");

  for (const url of [...deferred.keys()]) resolveLoad(url);
  await vi.waitFor(() => expect(onStatus).toHaveBeenLastCalledWith("ready"), { timeout: 10_000 });
  // The facial feature's texture and mask come from the held copies too.
  expect(textureUrls).toHaveLength(2);
  expect(textureUrls.every((url) => url.startsWith("blob:held/"))).toBe(true);
  expect(revokeObjectURL.mock.calls.map(([url]) => url).sort()).toEqual(createObjectURL.mock.results.map((r) => r.value).sort());

  scene.dispose();
  container.remove();
});

test("a scene built while its outfit is read loads no part until the outfit comes, then loads that outfit at once", async () => {
  const HAT8 = "urn:decentraland:matic:collections-v2:0xhat:8";
  const HAT9 = "urn:decentraland:matic:collections-v2:0xhat:9";
  const container = document.createElement("div");
  document.body.appendChild(container);
  const onStatus = vi.fn();
  const scene = createAvatarScene(container, { body: BODY, urns: [HAT8], outfitPending: true, onStatus });
  expect(container.querySelector("canvas")).not.toBeNull();
  await scene.setOutfit({ body: FEMALE, urns: [HAT8], outfitPending: true });
  await new Promise((r) => setTimeout(r, OUTFIT_SWAP_DEBOUNCE_MS * 2));
  expect(loads).toEqual([]);
  expect(vi.mocked(fetch).mock.calls.some(([, init]) => String(init?.body).includes("0xhat:"))).toBe(false);
  expect(onStatus.mock.calls).toEqual([["loading"]]);

  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const done = scene.setOutfit({ body: BODY, urns: [HAT8], outfit: { bodyShape: BODY, wearables: [HAT9] }, outfitPending: false });
  await vi.advanceTimersByTimeAsync(OUTFIT_SWAP_DEBOUNCE_MS - 1);
  expect(loads).toEqual(expect.arrayContaining([contentUrl(BODY), contentUrl(HAT9)]));
  expect(loads).not.toContain(contentUrl(HAT8));
  vi.useRealTimers();
  await done;
  expect(onStatus).toHaveBeenLastCalledWith("ready");

  scene.dispose();
  container.remove();
});
