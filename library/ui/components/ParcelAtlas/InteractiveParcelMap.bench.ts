// @vitest-environment jsdom
// Benchmark of the owned and selected overlays of the LAND map: the overlay computation alone, a client render with a
// new selection, and a render to a string on later uses of a tiles object. `vitest run` does not read this file. Run in
// library/ui:
//   pnpm exec vitest bench --run --project components components/ParcelAtlas/InteractiveParcelMap.bench.ts
import { render, type RenderResult } from "@testing-library/react";
import { createElement } from "react";
import { renderToString } from "react-dom/server";
import { bench, describe } from "vitest";

import { InteractiveParcelMap, computeOwnedCells, computeSelectedCells } from "./InteractiveParcelMap";
import { coordsId, type Coord, type LandTile, type Tiles } from "../../../shop/land/tiles";

/** Parcels on each side of an estate: every second block of this size is one estate of 64 parcels. */
const BLOCK = 8;
const FIRST_USES = 20;
const SPARES = 5;
const NO_SELECTION: ReadonlySet<string> = new Set();

function makeTiles(width: number, height: number): Tiles {
  const tiles: Tiles = {};
  for (let column = 0; column < width; column++) {
    for (let row = 0; row < height; row++) {
      const x = column - (width >> 1);
      const y = row - (height >> 1);
      const blockX = Math.floor(x / BLOCK);
      const blockY = Math.floor(y / BLOCK);
      const estateId = (blockX + blockY) % 2 === 0 ? `estate-${blockX}-${blockY}` : null;
      const tile: LandTile = { id: coordsId(x, y), x, y, kind: "owned", top: false, left: false, topLeft: false, owner: null, name: null, estateId, price: null, rentalPricePerDay: null };
      tiles[tile.id] = tile;
    }
  }
  return tiles;
}

function square(fromX: number, fromY: number, side: number): Coord[] {
  const coords: Coord[] = [];
  for (let x = fromX; x < fromX + side; x++) for (let y = fromY; y < fromY + side; y++) coords.push({ x, y });
  return coords;
}

const ids = (coords: readonly Coord[]) => coords.map((c) => coordsId(c.x, c.y));

// The estate of the block at 0,0, and a second square of 64 parcels for the render that changes the selection.
const ESTATE = square(0, 0, BLOCK);
const OTHER = square(16, 0, BLOCK);
const ESTATE_SET: ReadonlySet<string> = new Set(ids(ESTATE));
const OWNED = new Set(ids(square(-40, -40, 16)));
const RENTED = new Set([...OWNED].slice(0, 32));
const LAYERS = { owned: OWNED, rented: RENTED };

/** The overlay computation of one render. */
function overlay(tiles: Tiles, owned: ReadonlySet<string> | null, rented: ReadonlySet<string> | null, selection: ReadonlySet<string>, isEstate: boolean, strict: boolean): number {
  return computeOwnedCells(tiles, owned, rented).length + computeSelectedCells(tiles, selection, isEstate, strict).length;
}

for (const [width, height] of [
  [300, 300],
  [160, 150],
] as const) {
  const tiles = makeTiles(width, height);
  const count = (width * height).toLocaleString("en-US");

  describe(`overlay computation, ${count} tiles`, () => {
    bench("strict selection of 64", () => {
      overlay(tiles, null, null, ESTATE_SET, false, true);
    });

    bench("strict selection of 64 with 256 owned parcels", () => {
      overlay(tiles, OWNED, RENTED, ESTATE_SET, false, true);
    });

    bench("estate selection of 64, later uses of the tiles", () => {
      overlay(tiles, null, null, ESTATE_SET, true, false);
    });

    // Each call gets a tiles object that no call has read before. The copies are made outside the timed calls, with
    // spares: the runner calls the function a few more times than the timed count.
    let unread: Tiles[] = [];
    bench(
      "estate selection of 64, first use of the tiles",
      () => {
        const fresh = unread.pop();
        if (!fresh) throw new Error("no unread tiles object left");
        overlay(fresh, null, null, ESTATE_SET, true, false);
      },
      {
        time: 0,
        iterations: FIRST_USES,
        warmupTime: 0,
        warmupIterations: 3,
        setup: () => {
          unread = Array.from({ length: FIRST_USES + SPARES }, () => ({ ...tiles }));
        },
      },
    );

    bench("no selection, 256 owned parcels", () => {
      overlay(tiles, OWNED, RENTED, NO_SELECTION, true, false);
    });
  });

  describe(`component, ${count} tiles`, () => {
    let view: RenderResult | undefined;
    let flip = false;
    const map = (selection: readonly Coord[]) => createElement(InteractiveParcelMap, { tiles, mapBase: "/map", layers: LAYERS, selection, strictSelection: true });

    bench(
      "client render with a new strict selection of 64",
      () => {
        flip = !flip;
        view!.rerender(map(flip ? OTHER : ESTATE));
      },
      {
        setup: () => {
          view ??= render(map(ESTATE));
        },
        teardown: (_task, mode) => {
          if (mode === "run") view?.unmount();
        },
      },
    );

    // The cases above have read this tiles object, so the estate index is in the cache: this is a later use of the
    // tiles, not a first render. No host renders the map with tiles on a server.
    bench("render to a string with an estate selection of 64, later uses of the tiles", () => {
      renderToString(createElement(InteractiveParcelMap, { tiles, mapBase: "/map", selection: ESTATE, isEstate: true }));
    });
  });
}
