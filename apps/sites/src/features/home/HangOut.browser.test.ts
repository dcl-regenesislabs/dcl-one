// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/home/hangOut.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

it("gives Hang out now the shared CTA hover fill and decoration", async () => {
  await page.load();
  await page.until('document.querySelector(\'a[href="/play/"]\')');
  async function appearance(selector: string) {
    const link = `document.querySelector(${JSON.stringify(selector)})`;
    await page.evaluate(`${link}.scrollIntoView({ block: "center" })`);
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...(await page.center(selector)) });
    await page.until(`${link}.matches(":hover")`);
    await page.evaluate(`Promise.all(${link}.getAnimations({ subtree: true }).map(animation => animation.finished))`);
    return page.evaluate(`[getComputedStyle(${link}).backgroundColor, getComputedStyle(${link}, "::before").content]`);
  }
  const shared = await appearance('a[href="#shared"]');
  expect(await appearance('a[href="/play/"]')).toEqual(shared);
}, 30_000);
