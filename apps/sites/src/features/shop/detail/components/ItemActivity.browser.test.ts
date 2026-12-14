// @vitest-environment node
// The item page's activity block (Figma pdp-activity) and latest sales (pdp-sales-table) in a browser: each measured
// against Figma's frame at 1200 and 390 wide, with nine listings, seven owners, no offers and nine sales
// (itemActivity.browser.tsx). Two more blocks, a listing with no figure and an offer, are read for their price marks.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/detail/components/itemActivity.browser.tsx", { aliases: true, dedupe: ["viem", "zod"], prebundle: ["react/jsx-runtime", "viem", "zod"] });
beforeAll(page.open, 120_000);
afterAll(page.close);

type Geometry = { height: number; tab: number; row: number | null; buy: number | null; pagerLayout: string | null };

async function measure(width: number): Promise<Record<string, Geometry>> {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 2400, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelectorAll(':is(#frame-listings, #frame-owners, #frame-offers) [data-testid="item-activity"]').length === 3 && document.fonts.status === "loaded" && !!document.querySelector('#frame-offers [data-testid="activity-make-offer"]') && document.querySelectorAll('[data-testid="activity-owner"]').length === 5`);
  return page.evaluate<Record<string, Geometry>>(`(() => {
    const out = {};
    for (const tab of ["listings", "owners", "offers"]) {
      const block = document.querySelector('#frame-' + tab + ' [data-testid="item-activity"]');
      const row = block.querySelector('[data-testid^="activity-"]:not([data-testid="activity-make-offer"])');
      const buy = block.querySelector('[data-testid="activity-buy"]');
      const nav = block.querySelector('nav[data-layout]');
      out[tab] = {
        height: Math.round(block.getBoundingClientRect().height),
        tab: Math.round(block.querySelector('[role="tab"]').getBoundingClientRect().height),
        row: row ? Math.round(row.getBoundingClientRect().height) : null,
        buy: buy ? Math.round(buy.getBoundingClientRect().height) : null,
        pagerLayout: nav ? nav.getAttribute('data-layout') : null,
      };
    }
    return out;
  })()`);
}

type Sales = { height: number; row: number; title: number; pagerLayout: string | null };

async function measureSales(width: number): Promise<Sales> {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 3200, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelectorAll('#frame-sales [data-testid="sale-row"]').length === 5 && document.fonts.status === "loaded"`);
  return page.evaluate<Sales>(`(() => {
    const block = document.querySelector('#frame-sales [data-testid="latest-sales"]');
    const nav = block.querySelector('nav[data-layout]');
    return {
      height: Math.round(block.getBoundingClientRect().height),
      row: Math.round(block.querySelector('[data-testid="sale-row"]').getBoundingClientRect().height),
      title: Math.round(block.querySelector('h2').getBoundingClientRect().height),
      pagerLayout: nav ? nav.getAttribute('data-layout') : null,
    };
  })()`);
}

describe("when the latest sales are drawn at Figma's widths", () => {
  it("should match Figma's pdp-sales-table: 508px with 60px rows on desktop, 549px of 76px stacked cards with the counter on a phone", async () => {
    expect(await measureSales(1280)).toEqual({ height: 508, row: 60, title: 25, pagerLayout: "numbers" });
    expect(await measureSales(390)).toEqual({ height: 549, row: 76, title: 25, pagerLayout: "counter" });
  }, 120_000);
});

describe("when the activity block is drawn at Figma's desktop width", () => {
  it("should match Figma's desktop frame: 547px for every tab, 64px tabs, 60px rows, a 32px Buy and the numbered pages", async () => {
    const g = await measure(1280);
    expect(g.listings).toEqual({ height: 547, tab: 64, row: 60, buy: 32, pagerLayout: "numbers" });
    expect(g.owners).toEqual({ height: 547, tab: 64, row: 60, buy: null, pagerLayout: "numbers" });
    expect(g.offers).toEqual({ height: 547, tab: 64, row: null, buy: null, pagerLayout: null });
  }, 90_000);
});

describe("when the activity block is drawn at Figma's phone width", () => {
  it("should match Figma's mobile frames: 719, 519 and 689px, 35px tabs, stacked cards, a 44px Buy and the page counter", async () => {
    const g = await measure(390);
    expect(g.listings).toEqual({ height: 719, tab: 35, row: 96, buy: 44, pagerLayout: "counter" });
    expect(g.owners).toEqual({ height: 519, tab: 35, row: 56, buy: null, pagerLayout: "counter" });
    expect(g.offers).toEqual({ height: 689, tab: 35, row: null, buy: null, pagerLayout: null });
  }, 90_000);
});

type Look = {
  tabs: { size: string; weight: string; color: string; spacing: string; inline: string }[];
  expected: { secondary: string; primary: string; md: string; xs: string };
  gap: number;
  marks: number[];
  unpricedMarks: number[];
  offerMarks: number[];
  pagerEnd: number | null;
};

/** The tabs' type, the price cells' MANA mark and where the pagination ends, with the tokens they should read. */
async function look(width: number): Promise<Look> {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 3200, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelectorAll('#frame-sales [data-testid="sale-row"]').length === 5 && document.fonts.status === "loaded" && document.querySelectorAll('[data-testid="activity-owner"]').length === 5 && document.querySelectorAll('#frame-unpriced [data-testid="activity-listing"]').length === 1 && document.querySelectorAll('#frame-offer [data-testid="activity-offer"]').length === 1`);
  return page.evaluate<Look>(`(() => {
    const probe = (property, token) => {
      const e = document.createElement('span');
      e.style.setProperty(property, 'var(' + token + ')');
      document.body.append(e);
      const value = getComputedStyle(e).getPropertyValue(property);
      e.remove();
      return value;
    };
    const block = document.querySelector('#frame-listings [data-testid="item-activity"]');
    const tabs = [...block.querySelectorAll('[role="tab"]')];
    const [first, second] = tabs.map((t) => t.getBoundingClientRect());
    const visible = (e) => e.getBoundingClientRect().width > 0;
    const marks = [...document.querySelectorAll('#frame-listings [role="cell"] svg, #frame-sales [role="cell"] svg')]
      .filter((svg) => visible(svg) && svg.closest('.shop-price__mana'))
      .map((svg) => Math.round(svg.getBoundingClientRect().width));
    const widths = (selector) => [...new Set([...document.querySelectorAll(selector)].filter(visible).map((svg) => Math.round(svg.getBoundingClientRect().width)))];
    const nav = block.querySelector('nav[data-layout="numbers"]');
    const content = block.getBoundingClientRect().right - parseFloat(getComputedStyle(block).paddingRight);
    return {
      tabs: tabs.map((t) => {
        const s = getComputedStyle(t);
        return { size: s.fontSize, weight: s.fontWeight, color: s.color, spacing: s.letterSpacing, inline: s.paddingLeft + ' ' + s.paddingRight };
      }),
      expected: {
        secondary: probe('color', '--dcl-text-secondary'),
        primary: probe('color', '--dcl-text-primary'),
        md: probe('font-size', '--dcl-font-size-label-md-caps'),
        xs: probe('font-size', '--dcl-font-size-label-xs-caps'),
      },
      gap: Math.round(second.left - first.right),
      marks: [...new Set(marks)],
      unpricedMarks: widths('#frame-unpriced [role="cell"] [data-kind="mana-at-checkout"] svg'),
      offerMarks: widths('#frame-offer [role="cell"] .shop-price__mana svg'),
      pagerEnd: nav ? Math.round(nav.lastElementChild.getBoundingClientRect().right - content) : null,
    };
  })()`);
}

describe("when the activity's tabs, prices and pagination are drawn", () => {
  it("should draw Figma's tab-horizontal, the 20px mark in a price cell and the pagination flush with the table's edge", async () => {
    const desktop = await look(1280);
    const { secondary, primary, md, xs } = desktop.expected;
    // The selected tab first (Listings): the type stays, only the colour turns. Chrome reads a 0 letter-spacing as normal.
    expect(desktop.tabs).toEqual([
      { size: md, weight: "600", color: primary, spacing: "normal", inline: "4px 4px" },
      { size: md, weight: "600", color: secondary, spacing: "normal", inline: "4px 4px" },
      { size: md, weight: "600", color: secondary, spacing: "normal", inline: "4px 4px" },
    ]);
    expect(desktop.gap).toBe(8);
    expect(desktop.marks).toEqual([20]);
    // "MANA only" (a listing with no figure) and an offer's price draw the same 20px mark in their cells.
    expect(desktop.unpricedMarks).toEqual([20]);
    expect(desktop.offerMarks).toEqual([20]);
    expect(desktop.pagerEnd).toBe(0);
    const phone = await look(390);
    expect(phone.tabs.map((t) => [t.size, t.spacing, t.inline])).toEqual(Array(3).fill([xs, "0.5px", "4px 4px"]));
    expect(phone.tabs.map((t) => t.color)).toEqual([primary, secondary, secondary]);
    expect(phone.gap).toBe(4);
  }, 120_000);
});

describe("when the activity and the latest sales are drawn at either width", () => {
  // Where scrollbars take room (Linux, Windows), a scroller overflowing by a pixel adds a 15px scrollbar to the block.
  it("should leave no horizontal scroller overflowing, the pager's included", async () => {
    for (const width of [1280, 390]) {
      await page.send("Emulation.setDeviceMetricsOverride", { width, height: 3200, deviceScaleFactor: 1, mobile: false });
      await page.load();
      await page.until(`document.querySelectorAll('#frame-sales [data-testid="sale-row"]').length === 5 && document.fonts.status === "loaded" && document.querySelectorAll('[data-testid="activity-owner"]').length === 5`);
      const overflowing = await page.evaluate<string[]>(
        `[...document.querySelectorAll('[id^="frame-"] *')].filter((e) => /auto|scroll/.test(getComputedStyle(e).overflowX) && e.scrollWidth > e.clientWidth).map((e) => e.tagName + ' ' + e.scrollWidth + '>' + e.clientWidth)`,
      );
      expect({ width, overflowing }).toEqual({ width, overflowing: [] });
    }
  }, 120_000);
});
