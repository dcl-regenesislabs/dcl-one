// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "@/features/test-utils/browser/harness";

const page = browserPage("/src/routes/shop/frames/shopBars.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

type Bar = { transform: string; blur: string };

async function bars(width: number): Promise<{ top: Bar; tools: Bar }> {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until("!!document.querySelector('[data-section-subnav]')");
  return page.evaluate(`(() => {
    const bar = (el, blurred) => ({ transform: getComputedStyle(el).transform, blur: getComputedStyle(blurred, "::before").backdropFilter });
    return {
      top: bar(document.querySelector("[data-site-layout-navigation]"), document.querySelector("[data-site-layout] header")),
      tools: bar(document.querySelector(".cs__tools"), document.querySelector("[data-section-subnav]")),
    };
  })()`);
}

describe("the Shop's pinned bars", () => {
  it("on a desktop: each on its own layer, so a blurred bar can't drop out for a frame while the page scrolls, blur kept", async () => {
    const { top, tools } = await bars(1440);
    for (const bar of [top, tools]) {
      expect(bar.transform).not.toBe("none");
      expect(bar.blur).not.toBe("none");
    }
  }, 60_000);

  it("on a phone: no transform, so the top bar never becomes the containing block of the menu's fixed drawer", async () => {
    const { top, tools } = await bars(390);
    expect(top.transform).toBe("none");
    expect(tools.transform).toBe("none");
  }, 60_000);
});
