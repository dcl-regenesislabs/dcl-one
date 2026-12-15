// @vitest-environment node
// The wallet's two steps keep their words at a phone's width inside the Shop's body, a size container: the design
// system's Step hides its label only in the Stepper's own row (Stepper.module.css), never down this list. Measured in
// Chrome or Chromium, as jsdom applies no container query.
import { afterAll, beforeAll, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/checkout/components/authorizeStep.browser.tsx", {
  // library/ has no node_modules: viem resolves to Sites' copy.
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "viem", "zod"],
});
beforeAll(page.open, 120_000);
afterAll(page.close);

type Label = { text: string; width: number; hidden: boolean };

it.each([360, 1440])("at %i px both steps show their words", async (width) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelector('[aria-label="In your wallet"] li')`);
  const labels = await page.evaluate<Label[]>(`[...document.querySelectorAll('[aria-label="In your wallet"] li')].map((li) => {
    const label = li.lastElementChild;
    const style = getComputedStyle(label);
    return { text: label.textContent, width: Math.round(label.getBoundingClientRect().width), hidden: style.position === "absolute" || style.clipPath !== "none" };
  })`);
  expect(labels.map((l) => l.text)).toEqual(["Clear the earlier approval of 0.24 MANA", "Approve up to 2.04 MANA"]);
  for (const label of labels) {
    expect(label.hidden).toBe(false);
    expect(label.width).toBeGreaterThan(100);
  }
}, 30_000);

// Every run of text on one line of the dialog sits on that line's baseline: an amount with MANA's mark ("◎ 2.04 MANA")
// sits on the same one as the words around it. Two runs of the same font on one baseline have the same glyph box.
it.each([360, 1440])("at %i px puts every run of text on one line on the same baseline", async (width) => {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await page.until(`document.querySelector('[aria-label="In your wallet"] li')`);
  const off = await page.evaluate<string[]>(`(() => {
    const runs = [];
    const walker = document.createTreeWalker(document.querySelector('[role=dialog]') ?? document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.textContent.trim()) continue;
      const style = getComputedStyle(node.parentElement);
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const r of range.getClientRects()) {
        if (r.width < 1) continue;
        runs.push({ text: node.textContent.trim(), font: style.fontSize + " " + style.fontFamily, top: r.top, bottom: r.bottom });
      }
    }
    const off = [];
    for (const a of runs)
      for (const b of runs) {
        if (a === b || a.font !== b.font) continue;
        const overlap = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (overlap <= (a.bottom - a.top) / 2) continue; // not on one line
        if (Math.abs(a.bottom - b.bottom) > 0.5) off.push(a.text + " / " + b.text + ": " + (b.bottom - a.bottom).toFixed(2) + " px");
      }
    return off;
  })()`);
  expect(off).toEqual([]);
}, 30_000);
