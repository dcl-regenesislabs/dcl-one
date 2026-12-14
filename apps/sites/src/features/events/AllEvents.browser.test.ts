// @vitest-environment node
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";

const page = browserPage("/src/features/events/all-events.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

describe("when the server cannot measure the All Events viewport", () => {
  it("should show just the first day's mobile card on phones and all four day columns on desktop", async () => {
    await page.load();
    await page.until(`document.querySelector('nav[aria-label="Event days"]')`);
    for (const [width, expected] of [
      [360, 1],
      [1440, 4],
      [390, 1],
    ]) {
      await page.send("Emulation.setDeviceMetricsOverride", {
        width,
        height: 844,
        deviceScaleFactor: 1,
        mobile: false,
      });
      const visible = (selector: string) =>
        page.evaluate<number>(
          `[...document.querySelectorAll(${JSON.stringify(selector)})].filter(el => el.getBoundingClientRect().width > 0).length`,
        );
      expect(await visible('[aria-label="Event days"] li')).toBe(expected);
      expect(await visible('ul[aria-label^="Events for"]')).toBe(expected);
      expect(await visible('a[href="/events?id=2027-01-01"]')).toBe(expected === 1 ? 0 : 1);
    }
  }, 30_000);
});
