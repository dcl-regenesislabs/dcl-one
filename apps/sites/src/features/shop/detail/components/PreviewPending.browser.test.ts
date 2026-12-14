// @vitest-environment node
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

// The 3D preview's loading text sits over the preview's own background (the Shop's blue), where text/secondary read at
// 1.6:1: it is text/primary with a soft shadow.
const page = browserPage("/src/features/shop/detail/components/previewPending.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

it("should draw the loading text in text/primary with a soft shadow, readable over the preview's blue", async () => {
  await page.load();
  await page.until(`!!document.querySelector('[data-testid="preview-pending"]')`);
  const text = await page.evaluate<{ label: string; color: string; shadow: string }>(`(() => {
    const pending = document.querySelector('[data-testid="preview-pending"]');
    const style = getComputedStyle(pending);
    return { label: pending.textContent.trim(), color: style.color, shadow: style.textShadow };
  })()`);
  expect(text).toEqual({ label: "Loading 3D preview…", color: "rgb(252, 252, 252)", shadow: "rgba(0, 0, 0, 0.4) 0px 1px 2px" });
}, 30_000);
