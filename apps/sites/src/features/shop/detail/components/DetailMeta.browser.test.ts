// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

// The item page's creator and collection (Figma pdp-info): one row on a desktop, the creator over the collection on a
// phone, the collection's name cut short before the creator's.
const page = browserPage("/src/features/shop/detail/components/detailMeta.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

// `natural`: the width the badge would take with its whole name.
type Badge = { top: number; bottom: number; width: number; natural: number; cut: boolean };
type Meta = { row: number; overflows: boolean; creator: Badge; collection: Badge };
async function at(viewport: number, column: number) {
  await page.send("Emulation.setDeviceMetricsOverride", { width: viewport, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelectorAll('[data-kind="collection"]').length === 3`);
  return page.evaluate<Record<string, Meta>>(`(() => {
    document.getElementById("column").style.setProperty("--column", "${column}px");
    const badge = (el) => {
      const r = el.getBoundingClientRect(), name = el.querySelector('[data-testid="creator-name"]');
      const hidden = name.scrollWidth - name.clientWidth;
      return { top: r.top, bottom: r.bottom, width: r.width, natural: r.width + hidden, cut: hidden > 0 };
    };
    const out = {};
    for (const row of document.querySelectorAll(".shop-detail__meta")) {
      const box = row.getBoundingClientRect(), right = Math.max(...[...row.children].map((c) => c.getBoundingClientRect().right));
      out[row.id] = {
        row: box.width,
        overflows: row.scrollWidth > row.clientWidth || right > box.right,
        creator: badge(row.children[0]),
        collection: badge(row.children[1]),
      };
    }
    return out;
  })()`);
}

describe("on a desktop, in the 423px column of a 1440px page", () => {
  it("should keep the creator and the collection on one row, cutting the collection's name and not the creator's", async () => {
    const { short } = await at(1440, 423);
    expect(short.collection.top).toBe(short.creator.top);
    expect(short.creator.cut).toBe(false);
    expect(short.collection.cut).toBe(true);
  }, 30_000);

  it("should give a creator too long for the row half of it, cut short, and the collection the rest", async () => {
    const { long } = await at(1440, 423);
    expect(long.collection.top).toBe(long.creator.top);
    expect(long.creator.width).toBeCloseTo(long.row / 2, 0);
    expect(long.creator.cut).toBe(true);
    // The rest of the row, 32px after the creator, or less if its whole name needs less. Whether "Lumina" fits there
    // depends on the font the machine draws (Inter is a Git LFS file a checkout may not have), so the width is measured.
    expect(long.collection.width).toBeCloseTo(Math.min(long.collection.natural, long.row / 2 - 32), 0);
  }, 30_000);

  it("should keep two long names on one row, both cut short, without spilling past the column", async () => {
    const metas = await at(1440, 423);
    expect(metas.both.collection.top).toBe(metas.both.creator.top);
    expect(metas.both.creator.cut).toBe(true);
    expect(metas.both.collection.cut).toBe(true);
    expect(Object.values(metas).map((meta) => meta.overflows)).toEqual([false, false, false]);
  }, 30_000);
});

describe("on a phone, in the 358px column of a 390px page", () => {
  it("should put the collection under the creator, space/8 apart, each as wide as its name needs", async () => {
    const metas = await at(390, 358);
    const { short, long } = metas;
    expect(short.collection.top - short.creator.bottom).toBe(8);
    expect(short.creator.cut).toBe(false);
    expect(short.collection.cut).toBe(false);
    expect(long.creator.width).toBeGreaterThan(long.row / 2);
    expect(Object.values(metas).map((meta) => meta.overflows)).toEqual([false, false, false]);
  }, 30_000);
});
