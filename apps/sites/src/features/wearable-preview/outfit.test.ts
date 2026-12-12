// @vitest-environment jsdom
import { afterEach, expect, test, vi } from "vitest";
import { baseMeshHidden, computeHiding, fetchEntities, representationHashes, resolveOutfit } from "./outfit";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const baseAvatar = "urn:decentraland:off-chain:base-avatars:";

test("a legacy profile resolves the same outfit as a profile with current content pointers", async () => {
  const names = ["green_hoodie", "brown_pants", "sneakers", "casual_hair_01", "eyes_00", "eyebrows_00", "mouth_00", "beard"];
  const canonical = names.map(name => baseAvatar + name);
  const profile = (wearables: string[]) => ({
    ok: true,
    json: async () => ({ avatars: [{ avatar: { bodyShape: baseAvatar + "BaseMale", wearables } }] }),
  });
  vi.stubGlobal("fetch", vi.fn()
    .mockResolvedValueOnce(profile([...names.map(name => "dcl://base-avatars/" + name), canonical[0]!]))
    .mockResolvedValueOnce(profile(canonical)));
  const invite = await resolveOutfit("https://profile.test", { profile: "legacy" });
  const download = await resolveOutfit("https://profile.test", { profile: "current" });
  expect(invite.wearables).toEqual(canonical);
  expect(invite).toEqual(download);
});

test("a missing saved outfit falls back to its profile and leaves unknown pointers unresolved", async () => {
  const invalid = ["dcl://base-avatars/", "dcl://base-avatars/bad/path", "dcl://base-avatars/%ZZ"];
  const token = "urn:decentraland:matic:collections-v2:0xabc:1";
  vi.stubGlobal("fetch", vi.fn()
    .mockResolvedValueOnce({ ok: false, status: 404 })
    .mockResolvedValueOnce({
      ok: true,
      json: async () => ({ avatars: [{ avatar: { wearables: ["dcl://base-avatars/eyes_00", token + ":123", ...invalid] } }] }),
    }));
  const result = await resolveOutfit("https://profile.test", { outfit: { address: "missing" }, profile: "fallback" });
  expect(result.bodyShape).toBe(baseAvatar + "BaseMale");
  expect(result.wearables).toEqual([baseAvatar + "eyes_00", token, ...invalid]);
});

test("a stalled entity request times out and is evicted so retry fetches fresh metadata", async () => {
  vi.useFakeTimers();
  const fetch = vi.fn((_url: string, init: RequestInit) => new Promise((_resolve, reject) => {
    init.signal!.addEventListener("abort", () => reject(new DOMException("Aborted", "AbortError")));
  }));
  vi.stubGlobal("fetch", fetch);
  const failed = expect(fetchEntities("https://avatar.test", ["urn:body"])).rejects.toThrow("Aborted");
  await vi.runAllTimersAsync();
  await failed;
  const entity = { pointers: ["urn:body"] };
  fetch.mockResolvedValueOnce({ ok: true, json: async () => [entity] });
  expect(await fetchEntities("https://avatar.test", ["urn:body"])).toEqual(new Map([["urn:body", entity]]));
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("simultaneous previews share one metadata batch and reuse overlapping pointers", async () => {
  const fetch = vi.fn(async (_url: string, init: RequestInit) => ({
    ok: true,
    json: async () => (JSON.parse(String(init.body)).pointers as string[]).map(pointer => ({ pointers: [pointer.toUpperCase()] })),
  }));
  vi.stubGlobal("fetch", fetch);
  const previews = Array.from({ length: 10 }, (_, index) =>
    fetchEntities("https://grid.test", ["URN:BODY", `urn:outfit:${index}`]));
  const results = await Promise.all(previews);
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(JSON.parse(String(fetch.mock.calls[0]![1].body)).pointers).toHaveLength(11);
  results.forEach((result, index) => expect([...result.keys()]).toEqual(["urn:body", `urn:outfit:${index}`]));
  await fetchEntities("https://grid.test", ["urn:body", "urn:outfit:0"]);
  expect(fetch).toHaveBeenCalledTimes(1);
});

test("metadata batches isolate catalyst origins and respect the server pointer limit", async () => {
  const fetch = vi.fn(async (_url: string, init: RequestInit) => ({
    ok: true, json: async () => (JSON.parse(String(init.body)).pointers as string[]).map(pointer => ({ pointers: [pointer] })),
  }));
  vi.stubGlobal("fetch", fetch);
  const many = Array.from({ length: 1001 }, (_, index) => `urn:item:${index}`);
  const [first, second, empty] = await Promise.all([
    fetchEntities("https://first.test", many),
    fetchEntities("https://second.test", [many[0]!]),
    fetchEntities("https://empty.test", []),
  ]);
  expect(first.size).toBe(1001);
  expect(second.size).toBe(1);
  expect(empty.size).toBe(0);
  expect(fetch.mock.calls.map(([url, init]) => [url, JSON.parse(String(init.body)).pointers.length])).toEqual([
    ["https://first.test/content/entities/active", 1000],
    ["https://first.test/content/entities/active", 1],
    ["https://second.test/content/entities/active", 1],
  ]);
});

test("a failed batch releases every preview pointer for retry", async () => {
  const fetch = vi.fn().mockResolvedValueOnce({ ok: false, status: 503 });
  vi.stubGlobal("fetch", fetch);
  const first = fetchEntities("https://retry.test", ["urn:a"]);
  const second = fetchEntities("https://retry.test", ["urn:b"]);
  await expect(Promise.all([first, second])).rejects.toThrow("503");
  const entities = [{ pointers: ["urn:a", "urn:b"] }];
  fetch.mockResolvedValueOnce({ ok: true, json: async () => entities });
  expect((await fetchEntities("https://retry.test", ["urn:a", "urn:b"])).size).toBe(2);
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("a pointer with no active entity is asked again, and the cache keeps at most 512 entities", async () => {
  const fetch = vi.fn(async (_url: string, init: RequestInit) => ({
    ok: true,
    json: async () => (JSON.parse(String(init.body)).pointers as string[]).filter((p) => p !== "urn:new").map((p) => ({ pointers: [p] })),
  }));
  vi.stubGlobal("fetch", fetch);
  expect((await fetchEntities("https://bound.test", ["urn:new"])).size).toBe(0);
  fetch.mockImplementationOnce(async () => ({ ok: true, json: async () => [{ pointers: ["urn:new"] }] }));
  expect((await fetchEntities("https://bound.test", ["urn:new"])).size).toBe(1);
  expect(fetch).toHaveBeenCalledTimes(2);

  // 512 more push the oldest out; the newest stay.
  const many = Array.from({ length: 512 }, (_, index) => `urn:bound:${index}`);
  expect((await fetchEntities("https://bound.test", many)).size).toBe(512);
  await fetchEntities("https://bound.test", [many[511]!]);
  expect(fetch).toHaveBeenCalledTimes(3);
  await fetchEntities("https://bound.test", ["urn:new"]);
  expect(fetch).toHaveBeenCalledTimes(4);
});

test("a representation's files to download: each hash once, the main model but no other model, else the main file", () => {
  const male = "urn:decentraland:off-chain:base-avatars:BaseMale";
  const content = [
    { file: "M_lBody_CargoShorts.glb", hash: "h_male" },
    { file: "F_lBody_CargoShorts.glb", hash: "h_female" },
    { file: "CargoShorts.png", hash: "h_tex" },
    { file: "textures/CargoShorts_copy.png", hash: "h_tex" },
    { file: "thumbnail.png", hash: "h_thumb" },
  ];
  const listed = ["M_lBody_CargoShorts.glb", "F_lBody_CargoShorts.glb", "CargoShorts.png", "textures/CargoShorts_copy.png"];
  const entity = (contents?: string[]) => ({
    content,
    metadata: { data: { representations: [{ bodyShapes: [male], mainFile: "M_lBody_CargoShorts.glb", contents }] } },
  });
  expect(representationHashes(entity(listed), male.toLowerCase())).toEqual(["h_male", "h_tex"]);
  expect(representationHashes(entity(), male)).toEqual(["h_male"]);
});

const wearable = (category: string, data: Record<string, unknown> = {}) => ({ metadata: { data: { category, ...data } } });
const handsHidden = (items: Record<string, ReturnType<typeof wearable>>) =>
  baseMeshHidden(["basemale_hands_basemesh"], computeHiding(Object.keys(items), new Map(Object.entries(items))));

test("handwear that hides nothing leaves the body's hands showing", () => {
  expect(handsHidden({ "urn:watch": wearable("hands_wear") })).toBe(false);
});

test("hiding the handwear category leaves the body's hands showing", () => {
  expect(handsHidden({ "urn:hat": wearable("hat", { hides: ["hands_wear"] }) })).toBe(false);
});

test("a wearable that hides hands removes the body's hands", () => {
  expect(handsHidden({ "urn:gloves": wearable("hands_wear", { hides: ["hands"] }) })).toBe(true);
});

test("an upper body removes the body's hands unless it lifts the default", () => {
  expect(handsHidden({ "urn:shirt": wearable("upper_body") })).toBe(true);
  expect(handsHidden({ "urn:shirt": wearable("upper_body", { removesDefaultHiding: ["hands"] }) })).toBe(false);
});

const rulesFor = (items: Record<string, ReturnType<typeof wearable>>, bodyShape?: string, forceRender?: string[]) =>
  computeHiding(Object.keys(items), new Map(Object.entries(items)), bodyShape, forceRender);

test("two wearables that hide each other leave the higher category showing, with what it hides", () => {
  const rules = rulesFor({
    "urn:shoes": wearable("feet"),
    "urn:overalls": wearable("lower_body", { hides: ["upper_body"], replaces: ["lower_body"] }),
    "urn:dress": wearable("upper_body", { hides: ["lower_body", "feet"], removesDefaultHiding: ["hands"] }),
  });
  expect([...rules.hidden].sort()).toEqual(["feet", "lower_body"]);
  expect([...rules.equippedCats]).toEqual(["upper_body"]);
  expect(baseMeshHidden(["basefemale_hands_basemesh"], rules)).toBe(false);
});

test("a representation's own hides apply on its body shape only", () => {
  const female = "urn:decentraland:off-chain:base-avatars:BaseFemale";
  const hat = wearable("hat", { hides: ["hair"], representations: [{ bodyShapes: [female], overrideHides: ["head"] }] });
  expect([...rulesFor({ "urn:hat": hat }, female.toLowerCase()).hidden]).toEqual(["head"]);
  expect([...rulesFor({ "urn:hat": hat }, "urn:decentraland:off-chain:base-avatars:BaseMale").hidden]).toEqual(["hair"]);
});

test("a category the profile forces to render is not hidden", () => {
  const rules = rulesFor({ "urn:shirt": wearable("upper_body") }, undefined, ["hands"]);
  expect(baseMeshHidden(["basemale_hands_basemesh"], rules)).toBe(false);
});

test("a skin hides every base mesh", () => {
  const rules = rulesFor({ "urn:skin": wearable("skin"), "urn:shirt": wearable("upper_body") });
  expect(rules.skinEquipped).toBe(true);
  expect([...rules.equippedCats]).toEqual(["skin"]);
  expect(baseMeshHidden(["basemale_hands_basemesh"], rules)).toBe(true);
});
