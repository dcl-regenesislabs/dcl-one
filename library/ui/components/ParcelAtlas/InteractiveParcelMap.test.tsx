// @vitest-environment jsdom
import { render } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

vi.mock("../../../shop/land/tiles", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../../shop/land/tiles")>();
  return {
    ...actual,
    tilesByEstateId: vi.fn(actual.tilesByEstateId),
  };
});

import { InteractiveParcelMap, computeOwnedCells, computeSelectedCells } from "./InteractiveParcelMap";
import { coordsId, isTileInSelection, tilesByEstateId, type LandTile, type Tiles } from "../../../shop/land/tiles";

const tile = (x: number, y: number, over: Partial<LandTile> = {}): LandTile => ({
  id: coordsId(x, y),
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
  ...over,
});

describe("computeOwnedCells", () => {
  const tiles: Tiles = {
    "1,2": tile(1, 2),
    "3,4": tile(3, 4),
    "5,6": tile(5, 6),
  };

  it("returns owned tiles in set order with rented flags and skips missing coordinates", () => {
    const owned = new Set(["5,6", "99,99", "1,2", "toString"]);
    const rented = new Set(["5,6"]);

    const cells = computeOwnedCells(tiles, owned, rented);

    expect(cells.map((c) => [c.tile.id, c.rented])).toEqual([
      ["5,6", true],
      ["1,2", false],
    ]);
  });

  it("returns empty when tiles or owned set is empty or absent", () => {
    expect(computeOwnedCells(null, new Set(["1,2"]), null)).toEqual([]);
    expect(computeOwnedCells(tiles, null, null)).toEqual([]);
    expect(computeOwnedCells(tiles, new Set(), null)).toEqual([]);
  });
});

describe("computeSelectedCells", () => {
  const tiles: Tiles = {
    "0,0": tile(0, 0, { estateId: "estate-1" }),
    "0,1": tile(0, 1, { estateId: "estate-1" }),
    "1,0": tile(1, 0, { estateId: "estate-1" }),
    "5,5": tile(5, 5, { estateId: "estate-2" }),
    "5,6": tile(5, 6, { estateId: "estate-2" }),
    "10,10": tile(10, 10),
  };

  it("returns empty for an empty selection", () => {
    expect(computeSelectedCells(tiles, new Set(), false, false)).toEqual([]);
    expect(computeSelectedCells(null, new Set(), true, true)).toEqual([]);
  });

  it("returns stubs in selection order when tiles are not loaded", () => {
    const selection = new Set(["10,-2", "0,0", "3,4"]);
    const picked = computeSelectedCells(null, selection, false, false);

    expect(picked.map((t) => ({ id: t.id, x: t.x, y: t.y, kind: t.kind }))).toEqual([
      { id: "10,-2", x: 10, y: -2, kind: "owned" },
      { id: "0,0", x: 0, y: 0, kind: "owned" },
      { id: "3,4", x: 3, y: 4, kind: "owned" },
    ]);
  });

  it("keeps strict selection exact: existing tiles in order followed by missing stubs, without estate expansion", () => {
    const selection = new Set(["10,10", "99,99", "0,0", "-7,8"]);
    const picked = computeSelectedCells(tiles, selection, true, true);

    expect(picked.map((t) => t.id)).toEqual(["10,10", "0,0", "99,99", "-7,8"]);
    expect(picked[0]).toBe(tiles["10,10"]);
    expect(picked[1]).toBe(tiles["0,0"]);
    expect(picked[2]).toMatchObject({ id: "99,99", x: 99, y: 99, estateId: null, kind: "owned" });
    expect(picked[3]).toMatchObject({ id: "-7,8", x: -7, y: 8, estateId: null, kind: "owned" });
  });

  it("omits missing parcels when non-strict and tiles are present", () => {
    const selection = new Set(["10,10", "99,99", "0,0"]);
    const picked = computeSelectedCells(tiles, selection, false, false);

    expect(picked.map((t) => t.id)).toEqual(["10,10", "0,0"]);
  });

  it("expands only the first selected coordinate's estate in non-strict estate mode without duplicates", () => {
    const selection = new Set(["0,1", "5,5", "99,99"]);
    const picked = computeSelectedCells(tiles, selection, true, false);

    expect(picked.map((t) => t.id)).toEqual(["0,1", "5,5", "0,0", "1,0"]);
    // Estate 2 was not the first selected coordinate, so 5,6 must not be expanded.
    expect(picked.some((t) => t.id === "5,6")).toBe(false);
    // Missing parcel 99,99 must not produce a stub in non-strict mode when tiles are loaded.
    expect(picked.some((t) => t.id === "99,99")).toBe(false);
  });

  it("expands an estate whose id is the name of an Object.prototype member", () => {
    const odd: Tiles = { "0,0": tile(0, 0, { estateId: "constructor" }), "0,1": tile(0, 1, { estateId: "constructor" }), "4,4": tile(4, 4, { estateId: "__proto__" }) };

    expect(computeSelectedCells(odd, new Set(["0,0"]), true, false).map((t) => t.id)).toEqual(["0,0", "0,1"]);
    expect(computeSelectedCells(odd, new Set(["4,4"]), true, false).map((t) => t.id)).toEqual(["4,4"]);
  });

  // `isTileInSelection` has the same rule for one coordinate; the canvas of the Shop's LAND map reads it.
  it("selects the tiles that isTileInSelection selects", () => {
    const cases: [ids: string[], isEstate: boolean, strict: boolean][] = [
      [["0,0"], true, false],
      [["0,0"], false, false],
      [["0,0"], true, true],
      [["5,5", "0,0"], true, false],
      [["10,10", "0,1"], true, false],
    ];
    for (const [ids, isEstate, strict] of cases) {
      const selection = new Set(ids);
      const expected = Object.values(tiles).filter((t) => isTileInSelection(selection, tiles, t.x, t.y, isEstate, strict));
      const picked = computeSelectedCells(tiles, selection, isEstate, strict);

      expect(picked.map((t) => t.id).sort()).toEqual(expected.map((t) => t.id).sort());
    }
  });

  it("expands an estate from the tiles object of the call when two tiles objects are in use", () => {
    const before: Tiles = { "0,0": tile(0, 0, { estateId: "estate-1" }), "0,1": tile(0, 1, { estateId: "estate-1" }), "0,2": tile(0, 2) };
    // New data: the parcel 0,1 left the estate and the parcel 0,2 joined it.
    const after: Tiles = { "0,0": tile(0, 0, { estateId: "estate-1" }), "0,1": tile(0, 1), "0,2": tile(0, 2, { estateId: "estate-1" }) };
    const selection = new Set(["0,0"]);

    expect(computeSelectedCells(before, selection, true, false).map((t) => t.id)).toEqual(["0,0", "0,1"]);
    expect(computeSelectedCells(after, selection, true, false).map((t) => t.id)).toEqual(["0,0", "0,2"]);
    expect(computeSelectedCells(before, selection, true, false).map((t) => t.id)).toEqual(["0,0", "0,1"]);
  });

  it("returns one stub for two ids of the same missing parcel", () => {
    expect(computeSelectedCells(tiles, new Set(["7,7", "07,7"]), false, true).map((t) => t.id)).toEqual(["7,7"]);
    expect(computeSelectedCells(null, new Set(["7,7", "07,7"]), false, false).map((t) => t.id)).toEqual(["7,7"]);
  });

  it("returns one stub for each missing parcel of a large strict selection", () => {
    const selection = new Set<string>();
    for (let i = 0; i < 1500; i++) {
      selection.add(coordsId(i + 200, i - 200));
    }
    const picked = computeSelectedCells(tiles, selection, false, true);

    expect(picked).toHaveLength(1500);
    expect(picked[0]).toMatchObject({ id: "200,-200", x: 200, y: -200 });
    expect(picked[1499]).toMatchObject({ id: "1699,1299", x: 1699, y: 1299 });
  });
});

describe("InteractiveParcelMap overlays", () => {
  const tiles: Tiles = {
    "0,0": tile(0, 0, { estateId: "estate-1" }),
    "0,1": tile(0, 1, { estateId: "estate-1" }),
    "2,2": tile(2, 2),
    "3,3": tile(3, 3),
  };

  it("renders owned, rented, and expanded estate selection rects and updates selection independently", () => {
    const owned = new Set(["2,2", "3,3"]);
    const rented = new Set(["3,3"]);

    const view = render(
      <InteractiveParcelMap
        tiles={tiles}
        mapBase="/map"
        layers={{ owned, rented }}
        selection={[{ x: 0, y: 0 }]}
        isEstate
      />,
    );

    expect(view.container.querySelectorAll("rect.shop-landmap__owned")).toHaveLength(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__rented")).toHaveLength(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__selected")).toHaveLength(2);

    view.rerender(
      <InteractiveParcelMap
        tiles={tiles}
        mapBase="/map"
        layers={{ owned, rented }}
        selection={[{ x: 0, y: 0 }, { x: 42, y: -42 }]}
        isEstate
        strictSelection
      />,
    );

    expect(view.container.querySelectorAll("rect.shop-landmap__owned")).toHaveLength(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__rented")).toHaveLength(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__selected")).toHaveLength(2);
  });

  it("skips building the estate index when selection is empty and expands estates once selected", () => {
    const freshTiles: Tiles = {
      "0,0": tile(0, 0, { estateId: "estate-1" }),
      "0,1": tile(0, 1, { estateId: "estate-1" }),
      "2,2": tile(2, 2),
    };
    const spy = vi.mocked(tilesByEstateId);
    spy.mockClear();

    const view = render(
      <InteractiveParcelMap
        tiles={freshTiles}
        mapBase="/map"
        selection={[]}
        isEstate
      />,
    );

    expect(spy).not.toHaveBeenCalled();
    expect(view.container.querySelectorAll("rect.shop-landmap__selected")).toHaveLength(0);

    view.rerender(
      <InteractiveParcelMap
        tiles={freshTiles}
        mapBase="/map"
        selection={[{ x: 0, y: 0 }]}
        isEstate
      />,
    );

    expect(spy).toHaveBeenCalledTimes(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__selected")).toHaveLength(2);

    view.rerender(
      <InteractiveParcelMap
        tiles={freshTiles}
        mapBase="/map"
        selection={[{ x: 0, y: 1 }]}
        isEstate
      />,
    );

    expect(spy).toHaveBeenCalledTimes(1);
    expect(view.container.querySelectorAll("rect.shop-landmap__selected")).toHaveLength(2);
  });
});
