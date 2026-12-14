// @vitest-environment node
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/places/shareMenu.browser.tsx", { aliases: true, dedupe: ["viem", "zod"], prebundle: ["react/jsx-runtime", "@tanstack/react-query", "viem", "zod"] });
beforeAll(page.open, 120_000);
afterAll(page.close);

type Rect = { left: number; right: number; top: number; bottom: number };
const SHARE = '[aria-label="Share Place 4"]';
const rect = (selector: string) =>
  page.evaluate<Rect | null>(
    `(()=>{const e=document.querySelector(${JSON.stringify(selector)});if(!e)return null;const r=e.getBoundingClientRect();return{left:r.left,right:r.right,top:r.top,bottom:r.bottom}})()`,
  );

describe.each([1440, 390])("a place card's Share at %i px", (width) => {
  let errorStart: number;
  beforeEach(async () => {
    errorStart = page.runtimeErrors.length;
    await page.send("Page.bringToFront");
    await page.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
    await page.load();
    await page.until(`document.querySelector(${JSON.stringify(SHARE)})`);
  }, 30_000);

  afterEach(async () => {
    await page.send("Emulation.clearDeviceMetricsOverride");
    expect(page.runtimeErrors.slice(errorStart)).toEqual([]);
  });

  it("aligns the menu with the last button's right edge and keeps it clickable over the grid", async () => {
    await page.evaluate(`document.querySelector(${JSON.stringify(SHARE)}).scrollIntoView({block:"center"})`);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...(await page.center(SHARE)) });
    // A hovered card slides its actions in (250 ms) and the scroll's event fires a frame later: a press before both
    // settle opens the menu by a moving button, which the next scroll event then closes.
    await page.evaluate(`(async()=>{const b=document.querySelector(${JSON.stringify(SHARE)});let last="";for(let n=0;n<60;n++){await new Promise(r=>setTimeout(r,50));const r=b.getBoundingClientRect(),now=r.left+","+r.top;if(now===last)return;last=now}})()`);
    await page.press(await page.center(SHARE));
    await page.until(`document.querySelector('[role="menu"]')`);
    expect(await page.evaluate<string>(`document.querySelector(${JSON.stringify(SHARE)}).getAttribute("aria-expanded")`)).toBe("true");
    const menu = (await rect('[role="menu"]'))!;
    const button = (await rect(SHARE))!;
    expect(Math.round(menu.top)).toBe(Math.round(button.bottom + 4));
    expect(button.left + (menu.right - menu.left)).toBeGreaterThan(width);
    expect(Math.round(menu.right)).toBe(Math.round(button.right));
    expect(menu.left).toBeGreaterThanOrEqual(0);
    expect(menu.right).toBeLessThanOrEqual(width);
    // drawn whole over the card, which clips its own overflow: its corners are the menu's
    const corners = await page.evaluate<boolean[]>(`(()=>{const m=document.querySelector('[role="menu"]'),r=m.getBoundingClientRect();return [[r.left+12,r.top+12],[r.right-12,r.top+12],[r.left+12,r.bottom-12],[r.right-12,r.bottom-12]].map(([x,y])=>{const e=document.elementFromPoint(x,y);return e===m||m.contains(e)})})()`);
    expect(corners).toEqual([true, true, true, true]);
    expect(await page.evaluate<string>("location.pathname")).toBe("/");
  }, 30_000);
});
