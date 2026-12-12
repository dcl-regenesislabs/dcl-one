import { hiddenBy, itemHides } from "@explorer-core/engine/avatarHides";

type Rgb = { r: number; g: number; b: number };

interface ColorWrapper {
  color?: { r: number; g: number; b: number };
}

export interface OutfitData {
  address?: string;
  slot?: number;
  bodyShape?: string;
  wearables?: string[];
  skin?: ColorWrapper;
  hair?: ColorWrapper;
  eyes?: ColorWrapper;
}

export type AvatarColors = {
  skin: Rgb | null;
  hair: Rgb | null;
  eyes: Rgb | null;
};

interface Representation {
  bodyShapes?: string[];
  mainFile?: string;
  contents?: string[];
  overrideHides?: string[];
  overrideReplaces?: string[];
}

interface EntityData {
  category?: string;
  representations?: Representation[];
  hides?: string[];
  replaces?: string[];
  removesDefaultHiding?: string[];
  blockVrmExport?: boolean;
}

export interface Entity {
  pointers?: string[];
  content?: { file: string; hash: string }[];
  /** A wearable's files are under `data`; an emote's (ADR-74) under `emoteDataADR74`. */
  metadata?: { data?: EntityData; emoteDataADR74?: { representations?: Representation[]; loop?: boolean } };
}

interface Avatar {
  bodyShape?: string;
  wearables?: string[];
  forceRender?: string[];
  skin?: ColorWrapper;
  hair?: ColorWrapper;
  eyes?: ColorWrapper;
}

interface ProfileEnvelope {
  avatars?: { avatar?: Avatar }[];
}

interface OutfitSlot {
  slot?: number;
  outfit?: OutfitData;
}

interface OutfitsEnvelope {
  metadata?: { outfits?: OutfitSlot[] };
  outfits?: OutfitSlot[];
}

interface OutfitSource {
  body?: string;
  urns?: string[] | string;
  outfit?: OutfitData | null;
  profile?: string;
}

export interface ResolvedOutfit {
  bodyShape: string;
  wearables: string[];
  colors: AvatarColors;
  /** The categories the profile keeps showing whatever hides them; an outfit or a URN list names none. */
  forceRender?: string[];
}

export interface HidingRules {
  /** The categories hidden by a wearable that is itself shown. */
  hidden: Set<string>;
  /** The categories of the wearables that are shown. */
  equippedCats: Set<string>;
  skinEquipped: boolean;
}

const DEFAULT_BODY = "urn:decentraland:off-chain:base-avatars:BaseMale";
export const FACIAL_CATS = new Set(["eyes", "eyebrows", "mouth"]);

const itemUrn = (urn: string): string => {
  // Profile Lambdas preserve legacy base wearables. Active content entities use their URN pointers.
  const legacy = /^dcl:\/\/base-avatars\/([a-zA-Z0-9._~-]+)$/.exec(urn);
  if (legacy) return "urn:decentraland:off-chain:base-avatars:" + legacy[1];
  const p = urn.split(":");
  return p.length === 7 && p[3] !== undefined && /^collections-v[12]$/.test(p[3])
    ? p.slice(0, 6).join(":")
    : urn;
};

const colorOf = (c: ColorWrapper | null | undefined): Rgb | null =>
  c && c.color && typeof c.color.r === "number"
    ? { r: c.color.r, g: c.color.g, b: c.color.b }
    : null;

export const categoryOf = (e: Entity | undefined): string | null =>
  e?.metadata?.data?.category || null;

async function getJSON<T>(url: string, opts?: RequestInit): Promise<T> {
  const controller = new AbortController();
  const deadline = setTimeout(() => controller.abort(), 20000);
  try {
    const r = await fetch(url, { ...opts, signal: controller.signal });
    if (!r.ok) throw new Error(`${url} -> ${r.status}`);
    return await r.json() as T;
  } finally {
    clearTimeout(deadline);
  }
}

/**
 * The page's entities by `${base}|${pointer}`, oldest first: at most ENTITY_CACHE_MAX of them. A pointer with no
 * active entity is not kept, so an item indexed since shows on its next read.
 */
const entityCache = new Map<string, Promise<Entity | null>>();
const ENTITY_CACHE_MAX = 512;
const queuedEntities = new Map<string, {
  pointers: Set<string>;
  result: Promise<Map<string, Entity>>;
}>();
const MAX_ENTITY_POINTERS = 1000;

function queueEntities(base: string) {
  const queued = queuedEntities.get(base);
  if (queued) return queued;
  const pointers = new Set<string>();
  const result = Promise.resolve().then(async () => {
    queuedEntities.delete(base);
    const wanted = [...pointers];
    const requests: Promise<Entity[]>[] = [];
    for (let offset = 0; offset < wanted.length; offset += MAX_ENTITY_POINTERS) {
      requests.push(getJSON<Entity[]>(`${base}/content/entities/active`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({ pointers: wanted.slice(offset, offset + MAX_ENTITY_POINTERS) }),
      }));
    }
    const entities = new Map<string, Entity>();
    for (const entity of (await Promise.all(requests)).flat()) {
      for (const pointer of entity.pointers ?? []) {
        const key = String(pointer).toLowerCase();
        if (!entities.has(key)) entities.set(key, entity);
      }
    }
    return entities;
  });
  const batch = { pointers, result };
  queuedEntities.set(base, batch);
  return batch;
}

export function fetchEntities(base: string, pointers: string[]): Promise<Map<string, Entity>> {
  const wanted = [...new Set(pointers.map((p) => p.toLowerCase()))];
  let batch: ReturnType<typeof queueEntities> | null = null;
  const reads = wanted.map((p) => {
    const key = `${base}|${p}`;
    const held = entityCache.get(key);
    if (held) {
      // Most recently used last, so the bound drops the coldest entity.
      entityCache.delete(key);
      entityCache.set(key, held);
      return [p, held] as const;
    }
    batch ??= queueEntities(base);
    batch.pointers.add(p);
    const entry: Promise<Entity | null> = batch.result
      .then((entities) => {
        const entity = entities.get(p) ?? null;
        if (!entity && entityCache.get(key) === entry) entityCache.delete(key);
        return entity;
      })
      .catch((err) => {
        if (entityCache.get(key) === entry) entityCache.delete(key);
        throw err;
      });
    entityCache.set(key, entry);
    return [p, entry] as const;
  });
  while (entityCache.size > ENTITY_CACHE_MAX) entityCache.delete(entityCache.keys().next().value!);
  return Promise.all(
    reads.map(async ([p, read]) => [p, await read] as const),
  ).then((pairs) => {
    const map = new Map<string, Entity>();
    for (const [p, e] of pairs) if (e) map.set(p, e);
    return map;
  });
}

function representationFor(entity: Entity, bodyShape: string): Representation | undefined {
  const reps = entity?.metadata?.data?.representations || [];
  const bs = bodyShape.toLowerCase();
  return reps.find((r) => (r.bodyShapes || []).some((b) => String(b).toLowerCase() === bs)) || reps[0];
}

export function representationMainFile(entity: Entity, bodyShape: string): string | null {
  return representationFor(entity, bodyShape)?.mainFile || null;
}

export function representationContents(entity: Entity, bodyShape: string): string[] {
  const rep = representationFor(entity, bodyShape);
  return (rep?.contents?.length ? rep.contents : (entity.content || []).map((c) => c.file)).map(
    (n) => String(n).toLowerCase(),
  );
}

/**
 * The content hashes of the files this body's representation lists (else of its main file), each once. Another model
 * file is left out: the main model never loads one, and some representations list the other body's model.
 */
export function representationHashes(entity: Entity, bodyShape: string): string[] {
  const rep = representationFor(entity, bodyShape);
  const main = rep?.mainFile;
  const listed = rep?.contents?.length ? rep.contents : main ? [main] : [];
  const files = listed.filter((f) => f === main || !/\.(glb|gltf)$/i.test(f));
  const fileMap = fileMapFor(entity);
  const hashes = files.map((f) => {
    const name = String(f).toLowerCase();
    return fileMap.get(name) ?? fileMap.get(name.split("/").pop() ?? "");
  });
  return [...new Set(hashes.filter((h): h is string => Boolean(h)))];
}

export function fileMapFor(entity: Entity): Map<string, string> {
  const map = new Map<string, string>();
  for (const c of entity.content || []) {
    const f = String(c.file).toLowerCase();
    map.set(f, c.hash);
    const last = f.split("/").pop();
    if (last !== undefined) map.set(last, c.hash);
  }
  return map;
}

export async function resolveOutfit(base: string, src: OutfitSource): Promise<ResolvedOutfit> {
  let bodyShape = src.body || DEFAULT_BODY;
  let wearables = Array.isArray(src.urns)
    ? src.urns.slice()
    : String(src.urns || "")
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
  let colors: AvatarColors = { skin: null, hair: null, eyes: null };
  let forceRender: string[] | undefined;

  let outfit: OutfitData | null = src.outfit && typeof src.outfit === "object" ? src.outfit : null;
  if (outfit && outfit.address) {
    try {
      const env = await getJSON<OutfitsEnvelope>(
        `${base}/lambdas/outfits/${String(outfit.address).toLowerCase()}`,
      );
      const list = env?.metadata?.outfits || env?.outfits || [];
      const slot = outfit.slot ?? 0;
      outfit = (list.find((o) => o.slot === slot) || list[0])?.outfit || null;
    } catch {
      outfit = null;
    }
  }

  if (outfit && (Array.isArray(outfit.wearables) || outfit.bodyShape)) {
    if (outfit.bodyShape) bodyShape = outfit.bodyShape;
    if (Array.isArray(outfit.wearables)) wearables = outfit.wearables;
    colors = { skin: colorOf(outfit.skin), hair: colorOf(outfit.hair), eyes: colorOf(outfit.eyes) };
  } else if (src.profile) {
    const env = await getJSON<ProfileEnvelope>(
      `${base}/lambdas/profile/${String(src.profile).toLowerCase()}`,
    );
    const av: Avatar = (env.avatars || [])[0]?.avatar || {};
    if (av.bodyShape) bodyShape = av.bodyShape;
    if (Array.isArray(av.wearables) && av.wearables.length) wearables = av.wearables;
    colors = { skin: colorOf(av.skin), hair: colorOf(av.hair), eyes: colorOf(av.eyes) };
    if (Array.isArray(av.forceRender) && av.forceRender.length) forceRender = av.forceRender;
  }

  const seen = new Set<string>();
  wearables = wearables.map(itemUrn).filter((u) => (seen.has(u) ? false : (seen.add(u), true)));
  return forceRender ? { bodyShape, wearables, colors, forceRender } : { bodyShape, wearables, colors };
}

/**
 * What an outfit hides on `bodyShape`, by the rules the Explorer HUD uses (`avatarHides`): each item's hides, then
 * category priority, where an item that is hidden hides nothing itself.
 */
export function computeHiding(
  wearables: string[],
  byPointer: Map<string, Entity>,
  bodyShape?: string,
  forceRender: string[] = [],
): HidingRules {
  const equipped: { category: string; hides: string[] }[] = [];
  for (const urn of wearables) {
    const e = byPointer.get(urn.toLowerCase());
    const category = categoryOf(e);
    if (!e || !category) continue;
    equipped.push({ category, hides: itemHides(category, e.metadata?.data, bodyShape) });
  }
  const hidden = new Set(hiddenBy(equipped, forceRender).keys());
  const equippedCats = new Set(equipped.map((w) => w.category).filter((category) => !hidden.has(category)));
  return { hidden, equippedCats, skinEquipped: equippedCats.has("skin") };
}

const BASE_MESH_HIDERS: [string, (r: HidingRules) => boolean][] = [
  ["ubody_basemesh", (r) => r.equippedCats.has("upper_body") || r.hidden.has("upper_body")],
  ["lbody_basemesh", (r) => r.equippedCats.has("lower_body") || r.hidden.has("lower_body")],
  ["feet_basemesh", (r) => r.equippedCats.has("feet") || r.hidden.has("feet")],
  // Handwear sits on the hands: only a wearable that hides `hands`, as an upper body does by default, removes them.
  ["hands_basemesh", (r) => r.hidden.has("hands")],
  ["head_basemesh", (r) => r.hidden.has("head")],
  ["mask_eyes", (r) => r.hidden.has("eyes")],
  ["mask_eyebrows", (r) => r.hidden.has("eyebrows")],
  ["mask_mouth", (r) => r.hidden.has("mouth")],
];

export function baseMeshHidden(names: string[], rules: HidingRules): boolean {
  return BASE_MESH_HIDERS.some(
    ([suffix, pred]) =>
      names.some((n) => n.endsWith(suffix)) && (rules.skinEquipped || pred(rules)),
  );
}
