// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/places/liveNow.browser.tsx", {
  aliases: true,
  prebundle: ["@dcl/one-ui", "react/jsx-runtime"],
});
const NEXT = '[aria-label="More live places"]';
const PREVIOUS = '[aria-label="Previous live places"]';
const rail = `document.querySelector(${JSON.stringify(NEXT)}).closest("[role=group]").querySelector("ul")`;

beforeAll(async () => {
  await page.open();
  await page.send("Page.bringToFront");
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1280, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelector(${JSON.stringify(NEXT)})`);
}, 120_000);
afterAll(page.close);

describe("the Places Live Now rail at 1280 px", () => {
  it("lets a click under the disabled previous arrow reach the first card", async () => {
    await page.evaluate(`${rail}.scrollLeft = 0`);
    await page.until(`document.querySelector(${JSON.stringify(PREVIOUS)}).disabled`);
    const point = await page.center(PREVIOUS);
    const top = await page.evaluate<string>(`(() => {
      const el = document.elementFromPoint(${point.x}, ${point.y});
      return el.closest("li")?.querySelector("a")?.getAttribute("href") ?? el.tagName + "." + el.className;
    })()`);
    expect(top).toBe("/places/place-0");
    await page.press(point);
    await page.until(`window.opened.includes("place-0")`);
    await page.evaluate("window.opened.length = 0");
  }, 30_000);

  it("lets a click under the disabled next arrow reach the last card", async () => {
    await page.evaluate(`${rail}.scrollLeft = ${rail}.scrollWidth`);
    await page.until(`document.querySelector(${JSON.stringify(NEXT)}).disabled`);
    const point = await page.center(NEXT);
    await page.press(point);
    await page.until(`window.opened.includes("place-4")`);
    await page.evaluate(`(window.opened.length = 0, ${rail}.scrollLeft = 0)`);
    await page.until(`!document.querySelector(${JSON.stringify(NEXT)}).disabled`);
  }, 30_000);

  it("draws the next arrow over a place card", async () => {
    const overlaps = await page.evaluate<boolean>(`(() => {
      const a = document.querySelector(${JSON.stringify(NEXT)}).getBoundingClientRect();
      return [...${rail}.querySelectorAll("li")].some((li) => {
        const c = li.getBoundingClientRect();
        return c.left < a.right && c.right > a.left && c.top < a.bottom && c.bottom > a.top;
      });
    })()`);
    expect(overlaps).toBe(true);
  });

  it("keeps the arrow on top of the card at seven points across it", async () => {
    const hits = await page.evaluate<string[]>(`(() => {
      const button = document.querySelector(${JSON.stringify(NEXT)});
      const r = button.getBoundingClientRect();
      const points = [[0.5, 0.5], [0.2, 0.2], [0.8, 0.2], [0.2, 0.8], [0.8, 0.8], [0.1, 0.5], [0.9, 0.5]];
      return points.map(([fx, fy]) => {
        const top = document.elementsFromPoint(r.left + r.width * fx, r.top + r.height * fy)[0];
        return button === top || button.contains(top) ? "arrow" : top.tagName + "." + top.className;
      });
    })()`);
    expect(hits).toEqual(Array(7).fill("arrow"));
  });

  it("gives the arrow the hover and pages the rail on a click, without opening the card", async () => {
    const point = await page.center(NEXT);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
    expect(await page.evaluate<boolean>(`document.querySelector(${JSON.stringify(NEXT)}).matches(":hover")`)).toBe(true);
    await page.press(point);
    await page.until(`${rail}.scrollLeft > 50`);
    expect(await page.evaluate<string[]>("window.opened")).toEqual([]);
  }, 30_000);

  it("still opens a card from a click on its own body", async () => {
    await page.press(await page.center(`li:nth-child(3) a[href="/places/place-2"]`));
    await page.until(`window.opened.includes("place-2")`);
  }, 30_000);
});

describe.each([360, 390, 1440])("the Places Live Now panel at %i px", (width) => {
  it("only frames the live cards on desktop", async () => {
    await page.send("Emulation.setDeviceMetricsOverride", { width, height: 850, deviceScaleFactor: 1, mobile: false });
    await page.send("Emulation.setTouchEmulationEnabled", { enabled: width < 768 });
    await page.load();
    await page.until("typeof window.showPlacesRail === 'function'");
    expect(await page.evaluate<number>("innerWidth")).toBe(width);
    await page.evaluate("window.showPlacesRail(true)");
    await page.until("document.querySelector('section[aria-busy=true] li')");
    const bounds = "document.querySelector('section').getBoundingClientRect().bottom";
    const loadingBottom = await page.evaluate<number>(bounds);
    await page.evaluate("window.showPlacesRail(false)");
    await page.until("document.querySelector('section[aria-busy=false] li a')");
    expect(Math.abs((await page.evaluate<number>(bounds)) - loadingBottom)).toBeLessThan(1);
    const panel = await page.evaluate<{ gradient: boolean; shadow: boolean; inset: number }>(`(() => {
      const style = getComputedStyle(document.querySelector('section'));
      return { gradient: style.backgroundImage.includes('gradient'), shadow: style.boxShadow !== 'none', inset: parseFloat(style.paddingLeft) };
    })()`);
    expect(panel.gradient).toBe(width >= 768);
    expect(panel.shadow).toBe(width >= 768);
    expect(panel.inset > 0).toBe(width >= 768);
  }, 30_000);
});
