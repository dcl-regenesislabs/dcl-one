// @vitest-environment jsdom
import "../test-setup";
import { describe, expect, it } from "vitest";

import type { LandTile, Tiles } from "@shop/land/tiles";
import { landFootprint, nearbyOnSale, nearestPlaza, nearText, roadAccessText, roadSides } from "./landFacts";

const tile = (x: number, y: number, patch: Partial<LandTile> = {}): LandTile => ({
  id: `${x},${y}`,
  x,
  y,
  kind: "owned",
  top: false,
  left: false,
  topLeft: false,
  owner: null,
  name: null,
  estateId: null,
  price: null,
  rentalPricePerDay: null,
  ...patch,
});
const grid = (...tiles: LandTile[]): Tiles => Object.fromEntries(tiles.map((t) => [t.id, t]));

describe("landFacts", () => {
  it("finds the nearest plaza by name and the parcels between, adjacent being 0, and none past ten parcels", () => {
    const tiles = grid(tile(5, 0, { kind: "plaza", name: "Genesis Plaza" }), tile(40, 0, { kind: "plaza", name: "Far Plaza" }));
    expect(nearestPlaza(tiles, [{ x: 2, y: 0 }])).toEqual({ name: "Genesis Plaza", distance: 2 });
    expect(nearestPlaza(tiles, [{ x: 4, y: 0 }])).toEqual({ name: "Genesis Plaza", distance: 0 });
    expect(nearestPlaza(tiles, [{ x: 20, y: 30 }])).toBeNull();
    // the rent page's cut-off (proximity.ts): 9 parcels between still counts, 10 does not
    expect(nearestPlaza(grid(tile(0, 0, { kind: "plaza" })), [{ x: 10, y: 0 }])).toEqual({ name: null, distance: 9 });
    expect(nearestPlaza(grid(tile(0, 0, { kind: "plaza" })), [{ x: 11, y: 0 }])).toBeNull();
    expect(nearText({ name: "Genesis Plaza", distance: 2 })).toBe("Genesis Plaza (≈ 2 parcels)");
    expect(nearText({ name: null, distance: 0 })).toBe("A plaza (adjacent)");
  });

  it("names the sides a road touches, across an estate's parcels", () => {
    const tiles = grid(tile(0, 1, { kind: "road" }), tile(2, 0, { kind: "road" }), tile(1, -1, { kind: "plaza" }));
    expect(roadSides(tiles, [{ x: 0, y: 0 }, { x: 1, y: 0 }])).toEqual(["North", "East"]);
    expect(roadAccessText(["North", "East"])).toBe("Yes (North & East)");
    expect(roadAccessText(["North", "East", "South"])).toBe("Yes (North, East & South)");
    expect(roadAccessText([])).toBe("No");
  });

  it("lists LAND on sale nearest first, one card per estate with its size, leaving this LAND and its estate out", () => {
    const tiles = grid(
      tile(0, 0, { price: 10, estateId: "7" }),
      tile(1, 0, { price: 10, estateId: "7" }),
      tile(3, 0, { price: 5 }),
      tile(0, 5, { price: 1, estateId: "9" }),
      tile(0, 6, { price: 1, estateId: "9" }),
      tile(0, 7, { price: 1, estateId: "9" }),
      tile(2, 0),
    );
    const nearby = nearbyOnSale(tiles, [{ x: 0, y: 0 }, { x: 1, y: 0 }], "7");
    expect(nearby.map((n) => [n.tile.id, n.size, n.distance])).toEqual([
      ["3,0", 1, 2],
      ["0,5", 3, 5],
    ]);
  });

  it("reads an estate as the map draws it: the parcels its record lists plus the atlas tiles of that estate", () => {
    // the record lists (0,0) only; the atlas also puts (1,0) in estate 7, with a road east of it and LAND on sale beyond
    const tiles = grid(tile(0, 0, { estateId: "7" }), tile(1, 0, { estateId: "7" }), tile(2, 0, { kind: "road" }), tile(4, 0, { price: 5 }), tile(9, 9, { estateId: "8" }));
    const footprint = landFootprint(tiles, [{ x: 0, y: 0 }], "7");
    expect(footprint.map((p) => `${p.x},${p.y}`).sort()).toEqual(["0,0", "1,0"]);
    expect(roadAccessText(roadSides(tiles, footprint))).toBe("Yes (East)");
    expect(roadAccessText(roadSides(tiles, [{ x: 0, y: 0 }]))).toBe("No");
    expect(nearbyOnSale(tiles, footprint, "7").map((n) => [n.tile.id, n.distance])).toEqual([["4,0", 3]]);
    // a parcel, or no tiles, stays as listed
    expect(landFootprint(tiles, [{ x: 1, y: 0 }], null)).toEqual([{ x: 1, y: 0 }]);
    expect(landFootprint(null, [{ x: 0, y: 0 }], "7")).toEqual([{ x: 0, y: 0 }]);
  });

  it("expands by the open estate's own token, not by the estate the atlas gives its first listed parcel", () => {
    // estate 7's record still lists (5,5), which the atlas already puts in estate 8 with (6,5); 7 also has (1,0)
    const tiles = grid(tile(5, 5, { estateId: "8" }), tile(6, 5, { estateId: "8" }), tile(0, 0, { estateId: "7" }), tile(1, 0, { estateId: "7" }));
    const footprint = landFootprint(tiles, [{ x: 5, y: 5 }, { x: 0, y: 0 }], "7");
    expect(footprint.map((p) => `${p.x},${p.y}`).sort()).toEqual(["0,0", "1,0", "5,5"]);
  });

  it("names the nearest of several plazas", () => {
    const tiles = grid(tile(0, 6, { kind: "plaza", name: "North Plaza" }), tile(4, 0, { kind: "plaza", name: "East Plaza" }), tile(0, -8, { kind: "plaza", name: "South Plaza" }));
    expect(nearestPlaza(tiles, [{ x: 0, y: 0 }])).toEqual({ name: "East Plaza", distance: 3 });
  });

  it("keeps the ten nearest cards, a tie going to the southern one first, then the western", () => {
    // twelve parcels on sale, two at each distance from 1 to 6: one north (y = d), one east (x = d)
    const tiles = grid(...Array.from({ length: 6 }, (_, i) => [tile(0, i + 1, { price: 1 }), tile(i + 1, 0, { price: 1 })]).flat());
    const nearby = nearbyOnSale(tiles, [{ x: 0, y: 0 }], null);
    expect(nearby).toHaveLength(10);
    expect(nearby.map((n) => n.tile.id)).toEqual(["1,0", "0,1", "2,0", "0,2", "3,0", "0,3", "4,0", "0,4", "5,0", "0,5"]);
    expect(nearbyOnSale(tiles, [{ x: 0, y: 0 }], null, 3).map((n) => n.tile.id)).toEqual(["1,0", "0,1", "2,0"]);
  });

  it("never puts a plaza or road token next to itself", () => {
    // a two-parcel plaza token beside another plaza, and a two-parcel road token beside a road
    const tiles = grid(tile(0, 0, { kind: "plaza", name: "Own" }), tile(1, 0, { kind: "plaza", name: "Own" }), tile(4, 0, { kind: "plaza", name: "Other" }), tile(0, 5, { kind: "road" }), tile(1, 5, { kind: "road" }), tile(0, 6, { kind: "road" }));
    expect(nearestPlaza(tiles, [{ x: 0, y: 0 }, { x: 1, y: 0 }])).toEqual({ name: "Other", distance: 2 });
    expect(roadSides(tiles, [{ x: 0, y: 5 }, { x: 1, y: 5 }])).toEqual(["North"]);
  });
});
