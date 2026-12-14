import { afterEach, describe, expect, it, vi } from "vitest";

import { TILE_BASE_URL, tileUrl } from "@explorer-core/features/map/satellitePyramid";

import { landAerial, readSatelliteManifest, sameManifest, satelliteImages, tileImage, viewRect } from "./satelliteImagery";

/** A tile's level, from its URL (`…/<level>/<x>%2C<y>.jpg`). */
const levelOf = (url: string) => Number(url.split("/").at(-2));
/** Whether an image is one of the base chunks rather than a tile of the node's pyramid. */
const isBase = (url: string) => url.startsWith(TILE_BASE_URL);
/** The node's pyramid tiles among a view's images. */
const pyramid = (images: readonly { url: string }[]) => images.filter((image) => !isBase(image.url));

const manifest = new Map([
  ["2,6", "2026-11-09-143044"],
  ["3,3", "2026-11-12-notch"],
]);
const BASE = "/satellite-maps";

afterEach(() => vi.unstubAllGlobals());

describe("viewRect", () => {
  it("turns a view's corner parcels into explorer-core's parcel space, where parcel x spans [x - 1, x]", () => {
    expect(viewRect({ center: { x: 0, y: 0 }, zoom: 3, nw: { x: -10, y: 5 }, se: { x: 10, y: -5 } })).toEqual({ xMin: -11, xMax: 10, yMin: -6, yMax: 5 });
  });
});

describe("tileImage", () => {
  it("puts a tile on the Shop's grid with its top-left parcel in its top-left cell", () => {
    // level 7 tile (46, 104) begins at parcel (-37, -108), which is cell (133, 277) of the grid from (-170, 169)
    expect(tileImage(manifest, BASE, { level: 7, i: 46, j: 104 })).toEqual({
      url: "/satellite-maps/sections/2%2C6/2026-11-09-143044/7/46%2C104.jpg",
      left: 133,
      top: 277,
      size: 2.5,
    });
    // the grid's first level-3 tile covers parcels -152..-113 west to east and 152..113 north to south
    expect(tileImage(new Map([["0,0", "v"]]), BASE, { level: 3, i: 0, j: 0 })).toMatchObject({ left: 18, top: 17, size: 40 });
  });

  it("has no image for a section the manifest does not list", () => {
    expect(tileImage(manifest, BASE, { level: 3, i: 7, j: 7 })).toBeNull();
  });
});

describe("satelliteImages", () => {
  const view = { center: { x: -36, y: -108 }, zoom: 10, nw: { x: -60, y: -96 }, se: { x: -12, y: -120 } };

  it("draws the base chunks in view first, under the level-3 tiles, as the in-world map does", () => {
    const images = satelliteImages(manifest, BASE, view, 40);
    // the view spans parcels -61..-12 west to east, in base columns 2 and 3 of row 6
    const base = images.filter((image) => isBase(image.url));
    expect(base.map((image) => image.url)).toEqual([tileUrl(2, 6), tileUrl(3, 6)]);
    expect(images.slice(0, base.length)).toEqual(base);
    // each chunk covers its level-3 square: the same place as section 2,6's own level-3 tile
    expect(base[0]).toEqual({ ...tileImage(manifest, BASE, { level: 3, i: 2, j: 6 }), url: tileUrl(2, 6) });
  });

  it("lists the level-3 tiles in view first, then the sharper level the view asks for", () => {
    const images = pyramid(satelliteImages(manifest, BASE, view, 40));
    const levels = images.map((image) => levelOf(image.url));
    const firstDetail = levels.findIndex((level) => level > 3);
    expect(firstDetail).toBeGreaterThan(0);
    expect(levels.slice(0, firstDetail).every((level) => level === 3)).toBe(true);
    expect(levels.slice(firstDetail).every((level) => level === levels[firstDetail])).toBe(true);
    // 40 device px per parcel, between level 3 (25.6 image px per parcel) and level 4 (51.2): levelFor leans to 4
    expect(levels[firstDetail]).toBe(4);
    // 20 is nearer level 3, which the level-3 tiles already are: no finer level is asked for
    expect(pyramid(satelliteImages(manifest, BASE, view, 20)).every((image) => levelOf(image.url) === 3)).toBe(true);
  });

  it("asks for the level-3 tiles only when they are sharp enough, and leaves a section with no capture to its chunk", () => {
    const images = pyramid(satelliteImages(manifest, BASE, view, 4));
    expect(images.every((image) => levelOf(image.url) === 3)).toBe(true);
    expect(images.every((image) => image.url.includes("/sections/2%2C6/"))).toBe(true);
    // section 3,6 has no capture: its base chunk is all that draws there
    expect(satelliteImages(new Map(), BASE, view, 20).map((image) => image.url)).toEqual([tileUrl(2, 6), tileUrl(3, 6)]);
  });

  it("asks a whole-city view for the 16 level-3 tiles nearest its centre over all 64 base chunks, as the in-world map does", () => {
    const all = new Map(Array.from({ length: 64 }, (_, n) => [`${n % 8},${Math.floor(n / 8)}`, "v"] as const));
    const city = { center: { x: 0, y: 0 }, zoom: 1, nw: { x: -170, y: 169 }, se: { x: 169, y: -170 } };
    const all64 = satelliteImages(all, BASE, city, 2);
    // the whole 8×8 grid is drawn: no part of the photo is left to the atlas
    expect(new Set(all64.filter((image) => isBase(image.url)).map((image) => image.url))).toEqual(
      new Set(Array.from({ length: 64 }, (_, n) => tileUrl(n % 8, Math.floor(n / 8)))),
    );
    expect(all64.slice(0, 64).every((image) => isBase(image.url))).toBe(true);
    const images = pyramid(all64);
    expect(images).toHaveLength(16);
    const sections = images.map((image) => decodeURIComponent(image.url.split("/sections/")[1]!.split("/")[0]!));
    // the middle four sections, not a corner
    for (const middle of ["3,3", "4,3", "3,4", "4,4"]) expect(sections).toContain(middle);
    expect(sections).not.toContain("0,0");
  });
});

describe("readSatelliteManifest", () => {
  const answer = (status: number, body: unknown) =>
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify(body), { status })));

  it("reads the sections the node serves", async () => {
    answer(200, { sections: { "2,6": "2026-11-09-143044" } });
    expect(await readSatelliteManifest(BASE)).toEqual(new Map([["2,6", "2026-11-09-143044"]]));
    expect(fetch).toHaveBeenCalledWith("/satellite-maps/manifest.json", expect.anything());
  });

  it("is null when the node serves no satellite tiles", async () => {
    answer(404, "satellite map tiles off on this node");
    expect(await readSatelliteManifest(BASE)).toBeNull();
    answer(200, { sections: {} });
    expect(await readSatelliteManifest(BASE)).toBeNull();
  });

  it("fails on any other answer, so the manifest already read stays in use", async () => {
    answer(502, "satellite map manifest upstream failed");
    await expect(readSatelliteManifest(BASE)).rejects.toThrow("502");
    // a 200 that is not a manifest is a failure too, not "no tiles"; `{ sections: {} }` is the node's "none"
    answer(200, { error: "upstream" });
    await expect(readSatelliteManifest(BASE)).rejects.toThrow("not a satellite manifest");
    answer(200, { sections: [] });
    await expect(readSatelliteManifest(BASE)).rejects.toThrow("not a satellite manifest");
  });

  it("cancels a body it does not read, as the manifest is polled for as long as the page is open", async () => {
    for (const status of [404, 503]) {
      const response = new Response("not read", { status });
      const cancel = vi.spyOn(response.body!, "cancel");
      vi.stubGlobal("fetch", vi.fn(async () => response));
      await readSatelliteManifest(BASE).catch(() => undefined);
      expect(cancel, String(status)).toHaveBeenCalled();
    }
  });
});

describe("landAerial", () => {
  // well inside section 2,6, so the whole shot has a capture
  const estate = [
    { x: -52, y: -108 },
    { x: -51, y: -108 },
  ];

  it("centres the LAND in a shot as wide as the widest card, with its parcels in the shot's own parcels", () => {
    const shot = landAerial(manifest, BASE, estate, 1)!;
    // 2 x 1 parcels with 1.2 parcels of margin each side, wide enough for the narrowest card once pushed in 1.12
    expect(shot.height).toBeCloseTo(((2 + 2 * 1.2) * 1.12) / (220 / 188), 6);
    expect(shot.width / shot.height).toBeCloseTo(420 / 188, 6);
    const [a, b] = shot.parcels;
    expect(b!.left - a!.left).toBe(1);
    expect(a!.top).toBe(b!.top);
    // the LAND's middle is the shot's middle
    expect((a!.left + b!.left + 1) / 2).toBeCloseTo(shot.width / 2, 6);
    expect(a!.top + 0.5).toBeCloseTo(shot.height / 2, 6);
  });

  it("covers the whole shot with tiles of one level, sharper on a denser screen", () => {
    const one = landAerial(manifest, BASE, estate, 1)!;
    const two = landAerial(manifest, BASE, estate, 2)!;
    const level = (s: typeof one) => new Set(s.tiles.map((t) => levelOf(t.url)));
    expect(level(one).size).toBe(1);
    expect(Number([...level(two)][0])).toBe(Number([...level(one)][0]) + 1);
    for (const shot of [one, two]) {
      const left = Math.min(...shot.tiles.map((t) => t.left));
      const top = Math.min(...shot.tiles.map((t) => t.top));
      const right = Math.max(...shot.tiles.map((t) => t.left + t.size));
      const bottom = Math.max(...shot.tiles.map((t) => t.top + t.size));
      expect(left).toBeLessThanOrEqual(0);
      expect(top).toBeLessThanOrEqual(0);
      expect(right).toBeGreaterThanOrEqual(shot.width);
      expect(bottom).toBeGreaterThanOrEqual(shot.height);
      expect(shot.tiles.every((t) => t.url.startsWith("/satellite-maps/sections/2%2C6/2026-11-09-143044/"))).toBe(true);
    }
  });

  it("asks for the level the card shows, as the in-world map would: a few tiles, not dozens", () => {
    const parcel = [{ x: -52, y: -108 }];
    // a parcel's shot is 3.81 parcels tall in a 188px card pushed in 1.12: 55 device px per parcel at ratio 1, 111 at 2
    const one = landAerial(manifest, BASE, parcel, 1)!;
    const two = landAerial(manifest, BASE, parcel, 2)!;
    expect(new Set(one.tiles.map((t) => levelOf(t.url)))).toEqual(new Set([5]));
    expect(new Set(two.tiles.map((t) => levelOf(t.url)))).toEqual(new Set([6]));
    expect(one.tiles.length).toBeLessThanOrEqual(4);
    expect(two.tiles.length).toBeLessThanOrEqual(6);
  });

  it("asks no finer level than 7, and makes no shot where part of it has no capture or there is no LAND", () => {
    expect(landAerial(manifest, BASE, estate, 8)!.tiles.every((t) => levelOf(t.url) === 7)).toBe(true);
    expect(landAerial(new Map(), BASE, estate, 1)).toBeNull();
    // a shot reaching into section 3,6, which this manifest does not list
    expect(landAerial(manifest, BASE, [{ x: -33, y: -108 }], 1)).toBeNull();
    expect(landAerial(manifest, BASE, [], 1)).toBeNull();
  });

  it("keeps a long estate and its margin in the narrowest card once the shot has pushed in", () => {
    const all = new Map(Array.from({ length: 64 }, (_, n) => [`${n % 8},${Math.floor(n / 8)}`, "v"] as const));
    const row = Array.from({ length: 24 }, (_, i) => ({ x: -12 + i, y: 10 }));
    const shot = landAerial(all, BASE, row, 1)!;
    // what a 220px card shows of the shot at the end of the push in, in parcels
    const visibleWidth = (shot.height * (220 / 188)) / 1.12;
    expect(visibleWidth).toBeGreaterThanOrEqual(24 + 2 * 1.2 - 1e-9);
    expect(shot.height / 1.12).toBeGreaterThanOrEqual(1 + 2 * 1.2 - 1e-9);
    expect(shot.parcels).toHaveLength(24);
  });

  it("makes no shot that would reach past the captured city", () => {
    const all = new Map(Array.from({ length: 64 }, (_, n) => [`${n % 8},${Math.floor(n / 8)}`, "v"] as const));
    // the grid's top-left parcel: a centred shot would show a strip with no capture
    expect(landAerial(all, BASE, [{ x: -152, y: 150 }], 1)).toBeNull();
    expect(landAerial(all, BASE, [{ x: -140, y: 140 }], 1)).not.toBeNull();
  });

  it("gives parcels the outline can join: a whole number of parcels apart, as ShopLandAerial's outline needs", () => {
    const all = new Map(Array.from({ length: 64 }, (_, n) => [`${n % 8},${Math.floor(n / 8)}`, "v"] as const));
    const row = Array.from({ length: 5 }, (_, i) => ({ x: -2 + i, y: 10 }));
    const shot = landAerial(all, BASE, row, 1)!;
    const [first] = shot.parcels;
    // five in a row, one parcel apart on one line: the outline joins them into one shape
    expect(shot.parcels.map((p) => p.left - first!.left)).toEqual([0, 1, 2, 3, 4]);
    expect(new Set(shot.parcels.map((p) => p.top))).toEqual(new Set([first!.top]));
  });
});

describe("sameManifest", () => {
  it("compares the sections and their versions, not the maps", () => {
    expect(sameManifest(new Map(manifest), new Map(manifest))).toBe(true);
    expect(sameManifest(manifest, new Map([...manifest, ["4,4", "v"]]))).toBe(false);
    expect(sameManifest(manifest, new Map([["2,6", "2026-11-09-143044"], ["3,3", "newer"]]))).toBe(false);
    expect(sameManifest(null, null)).toBe(true);
    expect(sameManifest(manifest, null)).toBe(false);
  });
});
