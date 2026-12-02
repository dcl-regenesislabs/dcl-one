// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/discovery/components/assetCard.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

it.each([360, 390])("keeps the alternate MANA price clear of the cart button at %i px", async (width) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 844, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until('document.querySelector("[data-testid=card-price-mana]")');
  const layout = await page.evaluate<{ gap: number; requiredGap: number; buttonWidth: number }>(`(() => {
    const alternative = document.querySelector("[data-testid=card-price-mana]");
    const button = document.querySelector("[data-testid=card-add-round]");
    const range = document.createRange();
    range.selectNodeContents(alternative);
    const right = Math.max(...Array.from(range.getClientRects(), rect => rect.right));
    const target = button.getBoundingClientRect();
    const info = button.parentElement.parentElement;
    return {
      gap: target.left - right,
      requiredGap: Number.parseFloat(getComputedStyle(info).columnGap),
      buttonWidth: target.width,
    };
  })()`);
  expect(layout.requiredGap).toBeGreaterThan(0);
  expect(layout.buttonWidth).toBe(32);
  expect(layout.gap).toBeGreaterThanOrEqual(layout.requiredGap - 0.5);
}, 30_000);

it("keeps the shared wearable icon within its category chip on desktop", async () => {
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  const selector = ".shop-card__chip[data-variant=icon] .shop-ico";
  await page.until(`document.querySelector('${selector}')`);
  const glyph = await page.evaluate<{ width: number; height: number; background: string }>(`(() => {
    const icon = document.querySelector('${selector}');
    const { width, height } = icon.getBoundingClientRect();
    return { width, height, background: getComputedStyle(icon).backgroundColor };
  })()`);
  expect(glyph.width).toBeCloseTo(14.6, 1);
  expect(glyph.height).toBeCloseTo(14.6, 1);
  expect(glyph.background).toBe("rgba(0, 0, 0, 0)");
});
