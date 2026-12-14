// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/creators/components/SubNav/subNav.browser.tsx", {
  aliases: true,
  prebundle: ["react/jsx-runtime", "react-router", "@tanstack/react-query"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

// The landing field and the shell's --sub-nav-h assume these heights, the wash's bottom border included.
it.each([
  [1440, 64],
  [390, 44],
])("at %i px keeps the tabs %i px tall, with the landing field ending at their bottom edge", async (width, height) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until("document.querySelector('[data-section-subnav] a')");
  const box = await page.evaluate<{ tabs: number; tabsBottom: number; fieldBottom: number }>(`(() => {
    const tabs = document.querySelector("[data-section-subnav]").getBoundingClientRect();
    const field = document.querySelector("[data-section-subnav]").parentElement.querySelector("[aria-hidden]").getBoundingClientRect();
    return { tabs: tabs.height, tabsBottom: tabs.bottom, fieldBottom: field.bottom };
  })()`);
  expect(box.tabs).toBe(height);
  expect(box.fieldBottom).toBe(box.tabsBottom);
}, 30_000);
