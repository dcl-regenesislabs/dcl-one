// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/create-landing/createLanding.browser.tsx", {
  aliases: true,
  prebundle: ["react/jsx-runtime", "react-router", "@tanstack/react-query"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

it.each([
  [1100, "Join a Community of Creators"],
  [1280, "Join a Community of Creators"],
  [1280, "Benefit from a Creator-Centric Economy"],
  [1440, "Benefit from a Creator-Centric Economy"],
])("does not scroll the page sideways at %i px while the '%s' card grows on hover", async (width, title) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.load();
  const card = `[...document.querySelectorAll("h3")].find((h) => h.textContent === ${JSON.stringify(title)})?.closest("a")`;
  await page.until(card);
  const point = await page.evaluate<{ x: number; y: number }>(`(() => {
    const card = ${card};
    card.scrollIntoView({ block: "center" });
    const r = card.getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  })()`);
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
  await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished))");
  const overflow = await page.evaluate<{ scale: string; scrollWidth: number; clientWidth: number }>(`(() => ({
    scale: getComputedStyle(${card}.firstElementChild).transform,
    scrollWidth: document.documentElement.scrollWidth,
    clientWidth: document.documentElement.clientWidth,
  }))()`);
  expect(overflow.scale).toMatch(/^matrix\(1\.05,/);
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.clientWidth);
}, 30_000);
