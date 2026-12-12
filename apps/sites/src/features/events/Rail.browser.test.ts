// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/events/rail.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

type Arrow = { width: number; height: number; visible: boolean; onTop: boolean } | null;

const arrow = (name: string) =>
  page.evaluate<Arrow>(`(() => {
    const button = [...document.querySelectorAll("button[aria-label]")].find((b) => b.getAttribute("aria-label") === ${JSON.stringify(name)});
    if (!button) return null;
    const box = button.getBoundingClientRect();
    const hit = box.width > 0 ? document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2) : null;
    return { width: box.width, height: box.height, visible: box.width > 0 && box.height > 0, onTop: button === hit || button.contains(hit) };
  })()`);

// The scroller: the cards' track sits inside it.
const track = `document.querySelector("[data-card]").parentElement.parentElement`;
const scrollLeft = () => page.evaluate<number>(`${track}.scrollLeft`);
const trackWidth = () => page.evaluate<number>(`${track}.clientWidth`);
const overflow = () => page.evaluate<number>(`document.documentElement.scrollWidth - document.documentElement.clientWidth`);
const secondPageCurrent = `document.querySelector('[aria-label="Page 2 of 4"]').getAttribute("aria-current") === "true"`;

async function show(width: number) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelector('[aria-label="Page 1 of 4"]')`);
}

describe("an Events rail at 390 px", () => {
  beforeAll(() => show(390), 30_000);

  it("draws no arrows, keeps the dots and has no page overflow", async () => {
    expect(await arrow("Show next live scenes")).toMatchObject({ visible: false });
    expect(await arrow("Show previous live scenes")).toMatchObject({ visible: false });
    expect(await page.evaluate<number>(`document.querySelectorAll('[aria-label^="Page "]').length`)).toBe(4);
    expect(await overflow()).toBe(0);
  });

  it("pages with a swipe of the track and with the dots", async () => {
    expect(await page.evaluate<string>(`getComputedStyle(${track}).overflowX`)).toBe("auto");
    const width = await trackWidth();
    await page.evaluate(`${track}.scrollTo({ left: ${width}, behavior: "instant" })`);
    await page.until(secondPageCurrent);
    await page.press(await page.center('[aria-label="Page 1 of 4"]'));
    await page.until(`${track}.scrollLeft < 2`);
    expect(await scrollLeft()).toBeLessThan(2);
    expect(await overflow()).toBe(0);
  }, 30_000);
});

describe("an Events rail at 1440 px", () => {
  beforeAll(async () => {
    await show(1440);
    await page.until(`document.querySelector('[aria-label="Show next live scenes"]')`);
  }, 30_000);

  it("shows both 28px arrows over the cards, the previous one disabled on the first page, with no page overflow", async () => {
    expect(await arrow("Show next live scenes")).toEqual({ width: 28, height: 28, visible: true, onTop: true });
    expect(await arrow("Show previous live scenes")).toMatchObject({ width: 28, height: 28, visible: true });
    expect(await page.evaluate<boolean>(`document.querySelector('[aria-label="Show previous live scenes"]').disabled`)).toBe(true);
    expect(await overflow()).toBe(0);
  });

  it("takes the hover background", async () => {
    const point = await page.center('[aria-label="Show next live scenes"]');
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
    await page.until(
      `getComputedStyle(document.querySelector('[aria-label="Show next live scenes"]')).backgroundColor === "rgba(255, 255, 255, 0.2)"`,
    );
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
  });

  it("pages forward with the next arrow and back with the previous one", async () => {
    await page.press(await page.center('[aria-label="Show next live scenes"]'));
    const width = await trackWidth();
    await page.until(`Math.abs(${track}.scrollLeft - ${width}) < 2`);
    await page.until(secondPageCurrent);
    await page.until(`!document.querySelector('[aria-label="Show previous live scenes"]').disabled`);
    expect(await arrow("Show previous live scenes")).toEqual({ width: 28, height: 28, visible: true, onTop: true });
    await page.press(await page.center('[aria-label="Show previous live scenes"]'));
    await page.until(`${track}.scrollLeft < 2`);
    expect(await scrollLeft()).toBeLessThan(2);
    expect(await overflow()).toBe(0);
  }, 30_000);
});
