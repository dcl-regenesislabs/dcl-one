// @vitest-environment node
// The Buy Credits panel's packs in the shell's dialog (Figma "Choose your Credits Pack · DCL-ONE"): the design's four
// packs fill the wide Explorer modal at its 800×485, and a catalogue with more packs than fit keeps the close-button and
// every pack within the pointer's reach, scrolling inside the card. jsdom has no layout, so this drives Chrome or Chromium.
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../../../sites/src/features/test-utils/browser/harness";

// Served from this package, with its Vitest aliases (@hud-host is this host).
const page = browserPage("/test/browser/creditsTopUp.tsx", {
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
  await until("window.renderCredits");
}, 120_000);
afterAll(page.close);

type Card = {
  top: number;
  bottom: number;
  width: number;
  height: number;
  scrolls: boolean;
  sideways: boolean;
  scrollTop: number;
  closeHit: boolean;
  closeTop: number;
};

async function show(count: number) {
  await evaluate(`window.renderCredits(${count})`);
  await until(`document.querySelectorAll('dialog [role=group] li').length === ${count}`);
}

/** The card, its scroll area and whether the pointer reaches the close-button at its centre. */
const card = () =>
  evaluate<Card>(`(() => {
    const dialog = document.querySelector('dialog [role=group]');
    const r = dialog.getBoundingClientRect();
    const scroll = dialog.lastElementChild;
    const close = dialog.querySelector('button[aria-label="Close"]');
    const c = close.getBoundingClientRect();
    const hit = document.elementFromPoint(c.left + c.width / 2, c.top + c.height / 2);
    return {
      top: r.top, bottom: r.bottom, width: r.width, height: r.height,
      scrolls: scroll.scrollHeight > scroll.clientHeight, sideways: scroll.scrollWidth > scroll.clientWidth,
      scrollTop: scroll.scrollTop, closeHit: close.contains(hit), closeTop: c.top
    };
  })()`);

describe("the Buy Credits packs in the shell's dialog", () => {
  it("draw the design's four packs in the 800×485 wide Explorer modal, with nothing to scroll", async () => {
    await show(4);
    const geometry = await card();
    expect(geometry.width).toBe(800);
    expect(Math.abs(geometry.height - 485)).toBeLessThanOrEqual(1);
    expect(geometry.scrolls).toBe(false);
    // the packs reach into the card's padding, and nothing scrolls sideways
    expect(geometry.sideways).toBe(false);
    expect(geometry.closeHit).toBe(true);
  });

  it("keep the close-button and the last pack within reach when the catalogue has more packs than fit", async () => {
    await show(13);
    const opened = await card();
    // the card fits the screen less the HUD dialog's 40px, its close-button showing and under the pointer
    expect(opened.top).toBeGreaterThanOrEqual(0);
    expect(opened.bottom).toBeLessThanOrEqual(1080);
    expect(opened.height).toBeLessThanOrEqual(1080 - 40);
    expect(opened.closeTop).toBeGreaterThanOrEqual(0);
    expect(opened.closeHit).toBe(true);
    expect(opened.scrolls).toBe(true);
    expect(opened.sideways).toBe(false);

    // the wheel over the card scrolls its packs
    await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 960, y: 540, deltaX: 0, deltaY: 4000 });
    await until(`document.querySelector('dialog [role=group]').lastElementChild.scrollTop > 0`);
    // scrolled to the end, the last pack's price is inside the card and under the pointer, and the close-button stays put
    const last = await evaluate<{ inside: boolean; hit: boolean }>(`(() => {
      const scroll = document.querySelector('dialog [role=group]').lastElementChild;
      scroll.scrollTop = scroll.scrollHeight;
      const button = [...document.querySelectorAll('dialog [role=group] li button')].at(-1);
      const b = button.getBoundingClientRect();
      const s = scroll.getBoundingClientRect();
      const hit = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
      return { inside: b.top >= s.top && b.bottom <= s.bottom, hit: button.contains(hit) };
    })()`);
    expect(last).toEqual({ inside: true, hit: true });
    const scrolled = await card();
    expect(scrolled.closeTop).toBe(opened.closeTop);
    expect(scrolled.closeHit).toBe(true);
  });

  it("sit in the shared Modal's bare dialog: modal over the page, the 80% black overlay edge to edge and no backdrop of its own", async () => {
    await show(4);
    const shell = await evaluate<{ modal: boolean; name: string; backdrop: string; background: string; scrim: string; cover: boolean; focused: string; ring: boolean }>(`(() => {
      const d = document.querySelector('dialog');
      const scrim = d.querySelector('[aria-hidden="true"]');
      const s = scrim.getBoundingClientRect();
      return {
        modal: d.matches(':modal'),
        name: document.getElementById(d.getAttribute('aria-labelledby')).textContent,
        backdrop: getComputedStyle(d, '::backdrop').backgroundColor,
        background: getComputedStyle(d).backgroundColor,
        scrim: getComputedStyle(scrim).backgroundColor,
        cover: s.left === 0 && s.top === 0 && s.width === innerWidth && s.height === innerHeight,
        focused: document.activeElement.getAttribute('aria-label') || document.activeElement.textContent,
        ring: document.activeElement.matches(':focus-visible')
      };
    })()`);
    expect(shell).toMatchObject({ modal: true, name: "Buy Credits", backdrop: "rgba(0, 0, 0, 0)", background: "rgba(0, 0, 0, 0)", cover: true });
    expect(shell.scrim).toBe("rgba(0, 0, 0, 0.8)");
    // a pointer opened it in the app's frame (the page opens it quiet): its first focus draws no ring
    expect(shell.focused).toBe("Close");
    expect(shell.ring).toBe(false);
  });
});
