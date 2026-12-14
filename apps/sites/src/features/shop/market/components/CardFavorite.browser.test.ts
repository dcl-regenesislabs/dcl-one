// @vitest-environment node
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

// The heart on the Shop's cards (ShopCardFavorite, drawn by FavoriteCounter light/sm) in both of its homes: the
// catalogue grid's AssetCard and the favorites list's ItemCard.
const page = browserPage("/src/features/shop/market/components/cardFavorite.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

type Heart = { opacity: string; outline: string; focused: boolean; focusVisible: boolean; x: number; y: number };
const heart = (card: string) =>
  page.evaluate<Heart>(`(() => {
    const button = document.querySelector(${JSON.stringify(`#${card} button[aria-pressed]`)});
    const pill = button.parentElement, slot = pill.parentElement, r = pill.getBoundingClientRect(), o = getComputedStyle(pill);
    return {
      opacity: getComputedStyle(slot).opacity,
      outline: o.outlineStyle + " " + o.outlineWidth + " " + o.outlineColor,
      focused: document.activeElement === button,
      focusVisible: button.matches(":focus-visible"),
      x: r.x + r.width / 2,
      y: r.y + r.height / 2,
    };
  })()`);
const settle = () => page.evaluate("new Promise((resolve) => setTimeout(resolve, 300))");
const key = async (code: "Tab") => {
  await page.send("Input.dispatchKeyEvent", { type: "keyDown", key: code, code, windowsVirtualKeyCode: 9 });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: code, code, windowsVirtualKeyCode: 9 });
};
const click = async (x: number, y: number) => {
  for (const type of ["mousePressed", "mouseReleased"]) {
    await page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1 });
  }
};

beforeEach(async () => {
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 1600, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until('document.querySelectorAll("button[aria-pressed]").length === 3 && window.cardFavorite.path !== ""');
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
  await settle();
}, 30_000);

describe.each(["grid", "list-unsaved"])("the unsaved heart on the %s card", (card) => {
  it("waits for the card on a pointer that hovers, and shows with FavoriteCounter's ring once the keyboard reaches it", async () => {
    expect(await page.evaluate<boolean>('matchMedia("(hover: hover)").matches')).toBe(true);
    expect((await heart(card)).opacity).toBe("0");
    for (let tabs = 0; tabs < 60 && !(await heart(card)).focused; tabs++) await key("Tab");
    await settle();
    const focused = await heart(card);
    expect({ ...focused, x: 0, y: 0 }).toEqual({ focused: true, focusVisible: true, opacity: "1", outline: "solid 2px rgb(0, 0, 0)", x: 0, y: 0 });
  }, 30_000);

  it("toggles without opening the item", async () => {
    const { path } = await page.evaluate<{ path: string }>("window.cardFavorite");
    const { x, y } = await heart(card);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await click(x, y);
    await settle();
    const after = await page.evaluate<{ path: string; toggles: string[] }>("window.cardFavorite");
    expect(after.path).toBe(path);
    if (card === "list-unsaved") expect(after.toggles).toEqual(["unsaved"]);
  }, 30_000);
});

it("opens the item from the card itself, so the path above is what a press on the heart would change", async () => {
  const name = await page.evaluate<{ x: number; y: number }>(`(() => {
    const r = document.querySelector('#list-unsaved a[href*="/shop/item"]').getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  })()`);
  await click(name.x, name.y);
  // The link leaves the document, which ends an evaluate still running in the old one: the poll asks again.
  await expect.poll(() => page.evaluate<boolean>('location.pathname.startsWith("/shop/item/")'), { timeout: 10_000 }).toBe(true);
}, 30_000);

it("keeps a saved heart shown without the card's hover, all in ruby", async () => {
  const saved = await page.evaluate<{ opacity: string; color: string }>(`(() => {
    const button = document.querySelector("#list-saved button[aria-pressed=true]");
    return { opacity: getComputedStyle(button.parentElement.parentElement).opacity, color: getComputedStyle(button).color };
  })()`);
  expect(saved).toEqual({ opacity: "1", color: "rgb(255, 45, 85)" });
}, 30_000);
