// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../test-utils/browser/harness";

const page = browserPage("/src/features/components/chrome/topBar.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

const MENU = "header nav button[aria-haspopup=dialog]";
const BALANCES = ["credits", "ethereum", "polygon"];

type Box = { left: number; right: number; top: number; bottom: number } | null;
const PANEL = "[data-testid=navbar-panel]";

async function at(width: number) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until("document.querySelector('[data-testid=balances]')");
  await page.evaluate("document.fonts.ready.then(() => true)");
}

/** The visible box of each element `selector` matches, or null when it draws nothing. */
function boxes(selector: string) {
  return page.evaluate<Box[]>(`[...document.querySelectorAll(${JSON.stringify(selector)})].map((el) => {
    const r = el.getBoundingClientRect();
    const style = getComputedStyle(el);
    return el.getClientRects().length && r.width > 0 && r.height > 0 && style.visibility === "visible" && el.checkVisibility({ opacityProperty: true })
      ? { left: r.left, right: r.right, top: r.top, bottom: r.bottom }
      : null;
  })`);
}

const scrollWidth = () => page.evaluate<number>("document.documentElement.scrollWidth");

describe.each([320, 360, 390, 430])("the signed-in Sites top bar at %ipx", (width) => {
  it("does not scroll sideways and draws the whole menu button inside the viewport", async () => {
    await at(width);
    expect(await scrollWidth()).toBe(width);
    const [menu] = await boxes(MENU);
    expect(menu).not.toBeNull();
    expect(menu!.left).toBeGreaterThanOrEqual(0);
    expect(menu!.right).toBeLessThanOrEqual(width);
    expect(menu!.top).toBeGreaterThanOrEqual(0);
    expect(menu!.bottom).toBeLessThanOrEqual(844);
  }, 30_000);

  it("leaves the balances out of the bar and lists all three, inside the drawer, once the menu opens", async () => {
    await at(width);
    expect((await boxes("header nav [data-balance]")).every((box) => box === null)).toBe(true);
    await page.press(await page.center(MENU));
    await page.until(`document.querySelector("${PANEL} [data-testid=balances]")`);
    await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished))");
    const shown = await Promise.all(BALANCES.map((balance) => boxes(`${PANEL} [data-balance=${balance}]`)));
    for (const [box] of shown) {
      expect(box).not.toBeNull();
      expect(box!.left).toBeGreaterThanOrEqual(0);
      expect(box!.right).toBeLessThanOrEqual(width);
    }
    const [firstGroup] = await boxes(`${PANEL} ul > li:first-child`);
    expect(firstGroup).not.toBeNull();
    expect(Math.max(...shown.map(([box]) => box!.bottom))).toBeLessThanOrEqual(firstGroup!.top);
    // The drawer scrolls on its own: an overflow inside it would not show in the document's width.
    const drawer = await page.evaluate<{ scrollWidth: number; clientWidth: number }>(`(() => {
      const el = document.querySelector("${PANEL}");
      return { scrollWidth: el.scrollWidth, clientWidth: el.clientWidth };
    })()`);
    expect(drawer.scrollWidth).toBe(drawer.clientWidth);
    expect(await scrollWidth()).toBe(width);
  }, 30_000);
});

describe.each([768, 1024, 1440])("the signed-in Sites top bar at %ipx", (width) => {
  it("shows all three balances in the bar on one line without scrolling sideways", async () => {
    await at(width);
    const shown = await Promise.all(BALANCES.map((balance) => boxes(`header nav [data-balance=${balance}]`)));
    expect(shown.map(([box]) => box !== null)).toEqual([true, true, true]);
    const tops = await page.evaluate<number[]>(
      `[...document.querySelectorAll("header nav [data-balance]")].map((el) => Math.round(el.getBoundingClientRect().top))`,
    );
    expect(new Set(tops).size).toBe(1);
    expect(await scrollWidth()).toBe(width);
  }, 30_000);
});
