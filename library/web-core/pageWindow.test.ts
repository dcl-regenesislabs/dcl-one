import { describe, expect, it } from "vitest";

import { PAGE_SLOTS, pageWindow } from "./pageWindow";

describe("the pages a pager draws", () => {
  it("draws every page when they fit", () => {
    expect(pageWindow(2, 5)).toEqual([0, 1, 2, 3, 4]);
  });

  it("keeps the same number of slots on every page, so the arrows never move", () => {
    const widths = Array.from({ length: 40 }, (_, page) => pageWindow(page, 40).length);
    expect(new Set(widths)).toEqual(new Set([PAGE_SLOTS]));
  });

  it("slides the window at either end rather than shrinking it", () => {
    expect(pageWindow(0, 40)).toEqual([0, 1, 2, 3, 4, "gap", 39]);
    expect(pageWindow(39, 40)).toEqual([0, "gap", 35, 36, 37, 38, 39]);
  });

  it("centres the current page with its neighbours in the middle", () => {
    expect(pageWindow(20, 40)).toEqual([0, "gap", 19, 20, 21, "gap", 39]);
  });
});

describe("the pages a five-slot pager draws", () => {
  it("draws every page when they fit", () => {
    expect(pageWindow(2, 5, 5)).toEqual([0, 1, 2, 3, 4]);
  });

  it("keeps five slots on every page", () => {
    const widths = Array.from({ length: 40 }, (_, page) => pageWindow(page, 40, 5).length);
    expect(new Set(widths)).toEqual(new Set([5]));
  });

  it("slides the window at either end and keeps the first, the current and the last page between", () => {
    expect(pageWindow(1, 40, 5)).toEqual([0, 1, 2, "gap", 39]);
    expect(pageWindow(38, 40, 5)).toEqual([0, "gap", 37, 38, 39]);
    expect(pageWindow(20, 40, 5)).toEqual([0, "gap", 20, "gap", 39]);
  });
});

describe("the window on each page near the ends", () => {
  it.each([
    [5, 0, [0, 1, 2, "gap", 39]],
    [5, 1, [0, 1, 2, "gap", 39]],
    [5, 2, [0, 1, 2, "gap", 39]],
    [5, 3, [0, "gap", 3, "gap", 39]],
    [5, 20, [0, "gap", 20, "gap", 39]],
    [5, 36, [0, "gap", 36, "gap", 39]],
    [5, 37, [0, "gap", 37, 38, 39]],
    [5, 38, [0, "gap", 37, 38, 39]],
    [5, 39, [0, "gap", 37, 38, 39]],
    [7, 0, [0, 1, 2, 3, 4, "gap", 39]],
    [7, 1, [0, 1, 2, 3, 4, "gap", 39]],
    [7, 2, [0, 1, 2, 3, 4, "gap", 39]],
    [7, 3, [0, 1, 2, 3, 4, "gap", 39]],
    [7, 4, [0, "gap", 3, 4, 5, "gap", 39]],
    [7, 20, [0, "gap", 19, 20, 21, "gap", 39]],
    [7, 35, [0, "gap", 34, 35, 36, "gap", 39]],
    [7, 36, [0, "gap", 35, 36, 37, 38, 39]],
    [7, 37, [0, "gap", 35, 36, 37, 38, 39]],
    [7, 38, [0, "gap", 35, 36, 37, 38, 39]],
    [7, 39, [0, "gap", 35, 36, 37, 38, 39]],
  ])("%i slots on page %i of 40 draw %j", (slots, page, expected) => {
    expect(pageWindow(page, 40, slots)).toEqual(expected);
  });

  it.each([
    [5, 6, [[0, 1, 2, "gap", 5], [0, 1, 2, "gap", 5], [0, 1, 2, "gap", 5], [0, "gap", 3, 4, 5], [0, "gap", 3, 4, 5], [0, "gap", 3, 4, 5]]],
    [5, 7, [[0, 1, 2, "gap", 6], [0, 1, 2, "gap", 6], [0, 1, 2, "gap", 6], [0, "gap", 3, "gap", 6], [0, "gap", 4, 5, 6], [0, "gap", 4, 5, 6], [0, "gap", 4, 5, 6]]],
    [7, 8, [
      [0, 1, 2, 3, 4, "gap", 7], [0, 1, 2, 3, 4, "gap", 7], [0, 1, 2, 3, 4, "gap", 7], [0, 1, 2, 3, 4, "gap", 7],
      [0, "gap", 3, 4, 5, 6, 7], [0, "gap", 3, 4, 5, 6, 7], [0, "gap", 3, 4, 5, 6, 7], [0, "gap", 3, 4, 5, 6, 7],
    ]],
  ])("%i slots over %i pages draw each page's window", (slots, pages, expected) => {
    expect(Array.from({ length: pages }, (_, page) => pageWindow(page, pages, slots))).toEqual(expected);
  });

  it("never spends an ellipsis on a single page, and always draws the current page", () => {
    for (const slots of [5, 7, 9]) {
      for (let pages = slots + 1; pages <= 30; pages++) {
        for (let page = 0; page < pages; page++) {
          const drawn = pageWindow(page, pages, slots);
          expect(drawn).toContain(page);
          drawn.forEach((slot, i) => {
            if (slot !== "gap") return;
            const hidden = (drawn[i + 1] as number) - (drawn[i - 1] as number) - 1;
            expect(hidden, `${slots} slots, page ${page} of ${pages}: ${JSON.stringify(drawn)}`).toBeGreaterThan(1);
          });
        }
      }
    }
  });
});
