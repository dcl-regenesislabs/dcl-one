// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/discovery/components/gridPager.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

// From the bottom of the card grid to the top of the pager's controls, as the eye reads the gap.
const GAP = (grid: string, pager: string) => `(() => {
  const grid = document.querySelector(${JSON.stringify(grid)});
  const nav = document.querySelector(${JSON.stringify(pager)});
  const tops = [...nav.querySelectorAll("button, a")].map((c) => c.getBoundingClientRect()).filter((r) => r.height > 0).map((r) => r.top);
  return Math.min(...tops) - grid.getBoundingClientRect().bottom;
})()`;

it.each([
  [1440, 32],
  [390, 24],
])("keeps the pager %i px wide %i px clear of the card grid in the catalogue and on NAMEs", async (width, gap) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until('document.querySelectorAll("[data-testid=grid] [data-testid=card]").length > 0 && document.querySelectorAll("[data-testid=names-grid] [data-testid=name-card]").length > 0');
  expect(await page.evaluate<number>(GAP("[data-testid=grid]", 'nav[aria-label="Collectibles pages"]'))).toBeCloseTo(gap, 0);
  expect(await page.evaluate<number>(GAP("[data-testid=names-grid]", 'nav[aria-label="NAMEs pages"]'))).toBeCloseTo(gap, 0);
}, 60_000);
