// @vitest-environment node
// The Backpack's empty and error states sit between the category column and the card's right edge, in the modal
// over the lobby (a card with no detail column) as on the in-world page. jsdom has no layout, so this drives Chrome
// or Chromium.
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../../../sites/src/features/test-utils/browser/harness";

// Served from this package, with its Vitest aliases (@hud-host is this host).
const page = browserPage("/test/browser/backpackEmptyState.tsx", {
  root: fileURLToPath(new URL("../..", import.meta.url)),
  config: fileURLToPath(new URL("../../vitest.config.ts", import.meta.url)),
  aliases: true,
  dedupe: ["viem"],
  prebundle: ["react/jsx-runtime", "viem"],
});
const { evaluate, until } = page;
beforeAll(async () => {
  await page.open();
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await until("window.renderBackpack");
}, 120_000);
afterAll(page.close);

type Box = { left: number; right: number };
type Layout = { area: Box; card: Box; text: Box[]; covered: string[] };

const STATES = [
  { name: "the load error", failed: true, search: false, text: "Couldn't load your wearables" },
  { name: "an empty category", failed: false, search: false, text: "There are no items in this category." },
  { name: "a search with no results", failed: false, search: true, text: "meets this category or search criteria" },
];

async function show(modal: boolean, state: (typeof STATES)[number]) {
  await evaluate(`window.renderBackpack(${JSON.stringify({ modal, failed: state.failed })})`);
  if (state.search) {
    await until(`document.querySelector('input[placeholder="Search item"]')`);
    await evaluate(`document.querySelector('input[placeholder="Search item"]').focus()`);
    await page.send("Input.insertText", { text: "zzqq" });
  }
  await until(`document.querySelector('[aria-label=Catalog]')?.textContent.includes(${JSON.stringify(state.text)})`);
}

/** The catalogue's grid area, the card around it, every line of text the empty state draws, and the empty state's
 *  controls that something else covers at their centre. */
const layout = () =>
  evaluate<Layout>(`(() => {
    const area = document.querySelector('[aria-label=Catalog]');
    const card = area.closest('.' + window.backpackCardClass);
    const box = (r) => ({ left: r.left, right: r.right });
    const walker = document.createTreeWalker(area, NodeFilter.SHOW_TEXT);
    const text = [];
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.textContent.trim()) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const r of range.getClientRects()) text.push(box(r));
    }
    const covered = [...area.querySelectorAll('a, button')].filter((el) => {
      const r = el.getBoundingClientRect();
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return !el.contains(hit);
    }).map((el) => el.textContent.trim());
    return { area: box(area.getBoundingClientRect()), card: box(card.getBoundingClientRect()), text, covered };
  })()`);

describe.each([
  { where: "in the modal over the lobby", modal: true },
  { where: "on the in-world page", modal: false },
])("the Backpack's empty states $where", ({ modal }) => {
  it.each(STATES)("draws $name inside the card, centred beside the categories", async (state) => {
    await show(modal, state);
    const { area, card, text, covered } = await layout();
    expect(text.length).toBeGreaterThan(0);
    for (const line of text) {
      expect(line.left).toBeGreaterThanOrEqual(area.left);
      expect(line.right).toBeLessThanOrEqual(card.right);
    }
    const left = Math.min(...text.map((line) => line.left));
    const right = Math.max(...text.map((line) => line.right));
    expect(Math.abs((left + right) / 2 - (area.left + card.right) / 2)).toBeLessThanOrEqual(1);
    expect(covered).toEqual([]);
  });
});
