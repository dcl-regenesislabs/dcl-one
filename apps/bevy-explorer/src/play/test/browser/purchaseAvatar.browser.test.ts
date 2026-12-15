// @vitest-environment node
// The purchase dialog's avatar window over the page under it: the dialog is cut open where the engine's avatar shows,
// yet a press there still lands on the dialog, never on the page under it, and a press on an emote's STOP is still STOP's.
// A drag there turns the avatar and the wheel zooms it, passed to the app from the dialog; until then a hint says so, and a
// drag that starts on it turns the avatar too. STOP and the hint are painted above the cut: their pills alone, with the
// page (here; the engine's avatar in-world) showing around them, at any HUD scale.
// In the same dialog, the message steps: two buttons share their row equally, and an illustration sits where the design
// places it.
// jsdom has no layout or hit-testing, so this drives Chrome or Chromium.
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../../../sites/src/features/test-utils/browser/harness";

const page = browserPage("/test/browser/purchaseAvatar.tsx", {
  root: fileURLToPath(new URL("../..", import.meta.url)),
  config: fileURLToPath(new URL("../../vitest.config.ts", import.meta.url)),
  aliases: true,
  dedupe: ["viem"],
  prebundle: ["react/jsx-runtime", "viem"],
});
const { evaluate, until } = page;
/** STOP / PLAY, found in the page by its label (it carries no pressed state). */
const PLAY_BUTTON = "[...document.querySelectorAll('button')].find((b) => b.textContent === 'Stop' || b.textContent === 'Play')";
beforeAll(async () => {
  await page.open();
  await page.send("Emulation.setDeviceMetricsOverride", { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
  await page.load();
  await until("window.renderPurchase");
  await evaluate("window.renderPurchase('emote')");
  // STOP shows once the avatar is drawn, as the window opens.
  await until(`(${PLAY_BUTTON})?.textContent === 'Stop'`);
}, 120_000);
afterAll(page.close);

type Box = { x: number; y: number; width: number; height: number };
/** The avatar window: the box STOP stands in. */
const avatarWindow = () =>
  evaluate<Box>(`(() => { const r = (${PLAY_BUTTON}).parentElement.getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } })()`);
/** STOP / PLAY's own box. */
const playButton = () =>
  evaluate<Box>(`(() => { const r = (${PLAY_BUTTON}).getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } })()`);
/** STOP / PLAY's paint above the cut. */
const STOP_PAINT = "[...document.querySelectorAll('[data-shell-dialog] [aria-hidden=true] span')].find((s) => s.textContent === 'Stop' || s.textContent === 'Play')";
const stopPaint = () =>
  evaluate<Box>(`(() => { const r = (${STOP_PAINT}).getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } })()`);
/** The hint's box, wherever it is drawn. */
const hintBox = () =>
  evaluate<Box>(`(() => { const r = document.querySelector('span[data-over-play]').getBoundingClientRect(); return { x: r.x, y: r.y, width: r.width, height: r.height } })()`);
/** One screen pixel, as a PNG: two of them are the same colour when their PNGs are the same. */
const pixel = async (x: number, y: number) =>
  ((await page.send("Page.captureScreenshot", { format: "png", clip: { x, y, width: 1, height: 1, scale: 1 } })) as { data: string }).data;
/** A box's two opposite corner pixels, inside it but outside any pill's rounding. */
const corners = (b: Box) => [
  [Math.ceil(b.x), Math.ceil(b.y)],
  [Math.floor(b.x + b.width) - 1, Math.floor(b.y + b.height) - 1],
] as const;
/** The window at a viewport size: the HUD's scale follows it (1920×1080 is 1), and the window is measured again. */
async function viewport(width: number, height: number): Promise<void> {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  for (let i = 0; i < 3; i++) await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
}
/** What the pointer reaches at a point: the overlay itself, the page under it, what in the dialog, or outside the card.
 *  The card is the first group in the dialog's layers: inside the shared Modal the Shop's card is a named group. */
const hit = (x: number, y: number) =>
  evaluate<string>(`(() => { const el = document.elementFromPoint(${x}, ${y}); return el.hasAttribute('data-shell-dialog') ? 'overlay' : el.id === 'app' ? 'app' : el.closest('button') === (${PLAY_BUTTON}) ? 'stop' : el.closest('[data-shell-dialog-layers] [role=group]') ? 'dialog' : el.closest('[data-shell-dialog-layers]') ? 'outside' : el.tagName.toLowerCase() })()`);
const frames = () => evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
async function press(x: number, y: number): Promise<void> {
  for (const type of ["mouseMoved", "mousePressed", "mouseReleased"])
    await page.send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1 });
  await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
}

describe("the purchase dialog's avatar window", () => {
  it("is cut out of the dialog's scrim and card, the overlay left whole over the page", async () => {
    const w = await avatarWindow();
    const at = { x: w.x + w.width / 2, y: w.y + 60 };
    // Neither the card nor the scrim is there to hit: the window is open...
    expect(await hit(at.x, at.y)).toBe("overlay");
    // ...and the card around it is still the card.
    expect(await hit(w.x + w.width + 40, w.y + 60)).toBe("dialog");
  });

  it("keeps a real press in the window off the page under the dialog", async () => {
    const w = await avatarWindow();
    await press(w.x + w.width / 2, w.y + 60);
    expect(await evaluate("window.pressedOn")).toBe("overlay");
    expect(await evaluate("window.appPresses")).toBe(0);
  });

  it("paints STOP and the hint above the cut, the page showing at their boxes' corners, at the HUD's scale too", async () => {
    for (const [width, height, scale] of [[1920, 1080, "1.0000"], [1440, 810, "0.7500"]] as const) {
      await viewport(width, height);
      expect(await evaluate("document.documentElement.style.getPropertyValue('--ui-scale')")).toBe(scale);
      const w = await avatarWindow();
      // what shows through the open window: the page under the dialog
      const open = await pixel(Math.round(w.x + 20), Math.round(w.y + 60));
      // Around each pill, inside its box (STOP's is the button's): the page, not the dialog's scrim or card kept back there.
      const stop = await playButton();
      for (const box of [stop, await hintBox()])
        for (const [x, y] of corners(box)) expect(await pixel(x, y), `${width}: (${x}, ${y})`).toBe(open);
      // the pills themselves are drawn
      expect(await pixel(Math.round(stop.x + stop.width / 2), Math.round(stop.y + 4))).not.toBe(open);
      // STOP's paint stands where the button does (the button itself is in the cut, where Tab reaches it)
      const paint = await stopPaint();
      for (const key of ["x", "y", "width", "height"] as const) expect(Math.abs(paint[key] - stop[key])).toBeLessThan(0.5);
    }
    await viewport(1920, 1080);
  });

  it("takes a real press on STOP's paint from the overlay, as STOP's, never the page's", async () => {
    const stop = await stopPaint();
    const at = { x: stop.x + stop.width / 2, y: stop.y + stop.height / 2 };
    // the paint takes no press and the button is in the cut: the overlay is what the pointer reaches
    expect(await hit(at.x, at.y)).toBe("overlay");
    await press(at.x, at.y);
    expect(await evaluate("window.playing")).toBe(false);
    expect(await evaluate("window.appPresses")).toBe(0);
  });

  it("paints the hint over STOP, turns the avatar with a real drag that starts on it, then takes it away", async () => {
    const at = await evaluate<{ x: number; y: number; over: number }>(`(() => {
      const r = document.querySelector('span[data-over-play]').getBoundingClientRect();
      const stop = (${PLAY_BUTTON}).getBoundingClientRect();
      return { x: r.x + r.width / 2, y: r.y + r.height / 2, over: stop.top - r.bottom };
    })()`);
    expect(at.over).toBe(8);
    // It takes no press: the overlay under it is what the pointer reaches.
    expect(await hit(at.x, at.y)).toBe("overlay");
    await evaluate("window.hands = []");
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at, button: "none", buttons: 0 });
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", buttons: 1, clickCount: 1 });
    for (let step = 1; step <= 3; step++) {
      await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x + step * 10, y: at.y, button: "left", buttons: 1 });
      await frames();
    }
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: at.x + 30, y: at.y, button: "left", buttons: 0, clickCount: 1 });
    await frames();
    const hands = await evaluate<Array<{ kind: string; dx: number }>>("window.hands");
    expect(hands.every((h) => h.kind === "drag")).toBe(true);
    expect(hands.reduce((total, h) => total + h.dx, 0)).toBe(30);
    expect(await evaluate("window.appPresses")).toBe(0);
    // turned once: no hint, and the window is open where it was
    expect(await evaluate("document.querySelector('span[data-over-play]') == null")).toBe(true);
    expect(await hit(at.x, at.y)).toBe("overlay");
  });

  it("turns the avatar with a real drag in the window, and keeps it off the page under the dialog", async () => {
    const w = await avatarWindow();
    const from = { x: w.x + w.width / 2 - 40, y: w.y + 80 };
    await evaluate("window.hands = []");
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...from, button: "none", buttons: 0 });
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", ...from, button: "left", buttons: 1, clickCount: 1 });
    for (let step = 1; step <= 6; step++) {
      await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: from.x + step * 10, y: from.y, button: "left", buttons: 1 });
      await frames();
    }
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: from.x + 60, y: from.y, button: "left", buttons: 0, clickCount: 1 });
    await frames();
    const hands = await evaluate<Array<{ kind: string; dx: number; seconds: number }>>("window.hands");
    expect(hands.length).toBeGreaterThan(0);
    expect(hands.every((h) => h.kind === "drag" && h.seconds > 0)).toBe(true);
    expect(hands.reduce((total, h) => total + h.dx, 0)).toBe(60);
    expect(await evaluate("window.appPresses")).toBe(0);
  });

  it("zooms the avatar with the real wheel toward the pointer, and keeps the wheel from the page", async () => {
    const w = await avatarWindow();
    const at = { x: w.x + w.width / 2, y: w.y + w.height / 4 };
    await evaluate("window.hands = []");
    await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", ...at, deltaX: 0, deltaY: -200 });
    await frames();
    const hands = await evaluate<Array<{ kind: string; zoom: number; anchor: number }>>("window.hands");
    expect(hands).toHaveLength(1);
    expect(hands[0]!.kind).toBe("zoom");
    expect(hands[0]!.zoom).toBeCloseTo(Math.exp(0.3), 6);
    expect(hands[0]!.anchor).toBeCloseTo(0.25, 2);
    expect(await evaluate("window.wheelKept")).toBe(true);
  });

  it("rings STOP's paint when the keyboard reaches the button, inside its box, and presses it with Enter, at the HUD's scale too", async () => {
    for (const [width, height] of [[1920, 1080], [1440, 810]] as const) {
      await viewport(width, height);
      const paint = await stopPaint();
      const shot = async () => ((await page.send("Page.captureScreenshot", { format: "png", clip: { ...paint, scale: 1 } })) as { data: string }).data;
      await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
      await evaluate("document.activeElement?.blur()");
      await frames();
      const atRest = await shot();
      // Focused after a pointer press (on the card, the press its own), it is not rung, as the browser rings no button so.
      const card = await avatarWindow();
      await press(card.x + card.width + 40, card.y + 60);
      await evaluate(`(${PLAY_BUTTON}).focus()`);
      await frames();
      expect(await evaluate(`(${PLAY_BUTTON}).matches(':focus-visible')`)).toBe(false);
      expect(await evaluate(`getComputedStyle(${STOP_PAINT}).outlineStyle`)).toBe("none");
      // To the control before it and back, by the keyboard.
      await evaluate(`(${PLAY_BUTTON}).focus()`);
      for (const modifiers of [8, 0])
        for (const type of ["keyDown", "keyUp"])
          await page.send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9, modifiers });
      await frames();
      expect(
        await evaluate<{ stop: boolean; visible: boolean; ring: string; inside: boolean }>(`(() => {
          const el = document.activeElement;
          const s = getComputedStyle(${STOP_PAINT});
          return {
            stop: el === (${PLAY_BUTTON}),
            visible: el.matches(':focus-visible'),
            ring: s.outlineStyle + ' ' + s.outlineWidth,
            inside: parseFloat(s.outlineOffset) + parseFloat(s.outlineWidth) <= 0,
          };
        })()`),
        `${width}`,
      ).toEqual({ stop: true, visible: true, ring: "solid 2px", inside: true });
      // ...and it is there to see.
      expect(await shot()).not.toBe(atRest);
      // Enter presses it, the paint saying what the next press does.
      const playing = await evaluate<boolean>("window.playing");
      const label = await evaluate<string>(`(${STOP_PAINT}).textContent`);
      for (const type of ["keyDown", "keyUp"])
        await page.send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, ...(type === "keyDown" ? { text: "\r" } : {}) });
      await frames();
      expect(await evaluate("window.playing")).toBe(!playing);
      expect(await evaluate(`(${STOP_PAINT}).textContent`)).not.toBe(label);
      // the ring goes with the focus
      await evaluate("document.activeElement?.blur()");
      await frames();
      expect(await evaluate(`getComputedStyle(${STOP_PAINT}).outlineStyle`)).toBe("none");
    }
    await viewport(1920, 1080);
  });

  it("gives the focus to CANCEL when STOP goes with it (a passport took the stage), where Tab and Escape still work", async () => {
    // To STOP by the keyboard: rung.
    await evaluate(`(${PLAY_BUTTON}).focus()`);
    for (const modifiers of [8, 0])
      for (const type of ["keyDown", "keyUp"])
        await page.send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9, modifiers });
    await frames();
    expect(await evaluate(`document.activeElement === (${PLAY_BUTTON}) && document.activeElement.matches(':focus-visible')`)).toBe(true);
    const focus = () =>
      evaluate<{ text: string; action: boolean; dialog: boolean; rung: boolean }>(`(() => {
        const el = document.activeElement;
        return { text: el.textContent.trim().toLowerCase(), action: el.closest('[data-dialog-actions]') != null, dialog: el.closest('[data-shell-dialog]') != null, rung: el.matches(':focus-visible') };
      })()`);
    // The app answers `failed`: STOP goes, and the focus it held goes to the dialog's first action, rung as STOP was.
    await evaluate("window.answer('failed')");
    await frames();
    expect(await evaluate(`(${PLAY_BUTTON}) == null`)).toBe(true);
    expect(await focus()).toEqual({ text: "cancel", action: true, dialog: true, rung: true });
    // Tab still cycles in the dialog...
    for (const type of ["keyDown", "keyUp"])
      await page.send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9, modifiers: 0 });
    await frames();
    expect((await focus()).dialog).toBe(true);
    // ...and Escape still closes it.
    const closes = await evaluate<number>("window.closes");
    for (const type of ["keyDown", "keyUp"])
      await page.send("Input.dispatchKeyEvent", { type, key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
    await frames();
    expect(await evaluate("window.closes")).toBe(closes + 1);
    // The avatar back: STOP with it, neither taking the focus nor rung.
    const before = await focus();
    await evaluate("window.answer('ready')");
    await frames();
    expect(await evaluate(`(${PLAY_BUTTON}) != null`)).toBe(true);
    expect(await focus()).toEqual(before);
    expect(await evaluate(`getComputedStyle(${STOP_PAINT}).outlineStyle`)).toBe("none");
    // STOP focused after a pointer press, unrung: CANCEL takes the focus unrung too.
    const card = await avatarWindow();
    await press(card.x + card.width + 40, card.y + 60);
    await evaluate(`(${PLAY_BUTTON}).focus()`);
    await frames();
    expect(await evaluate(`document.activeElement === (${PLAY_BUTTON}) && !document.activeElement.matches(':focus-visible')`)).toBe(true);
    await evaluate("window.answer('failed')");
    await frames();
    expect(await focus()).toEqual({ text: "cancel", action: true, dialog: true, rung: false });
    await evaluate("window.answer('ready')");
    await frames();
  });
});

// A dialog taller than the screen scrolls, and its scroll area cuts the window as it cuts the rest of the card. The
// tallest Insufficient Funds (two lines of name, the simulation note) is 1033px of a 1040px cap, so here the cap is
// lowered to make it scroll.
describe("the purchase dialog's avatar window in a dialog that scrolls", () => {
  /** The scroll area's box in view, and where it is scrolled to. */
  const area = () =>
    evaluate<{ top: number; bottom: number; scrolls: boolean }>(`(() => {
      const scroll = document.querySelector('[data-shell-dialog-layers] [role=group]').querySelector(':scope > div');
      const r = scroll.getBoundingClientRect();
      return { top: r.top + scroll.clientTop, bottom: r.top + scroll.clientTop + scroll.clientHeight, scrolls: scroll.scrollHeight > scroll.clientHeight };
    })()`);
  const scrollTo = async (top: number) => {
    await evaluate(`document.querySelector('[data-shell-dialog-layers] [role=group]').querySelector(':scope > div').scrollTop = ${top}`);
    for (let i = 0; i < 3; i++) await frames();
  };
  /** A real drag from `at`, 30px to the right. */
  async function drag(at: { x: number; y: number }): Promise<void> {
    await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at, button: "none", buttons: 0 });
    await page.send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", buttons: 1, clickCount: 1 });
    for (let step = 1; step <= 3; step++) {
      await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: at.x + step * 10, y: at.y, button: "left", buttons: 1 });
      await frames();
    }
    await page.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: at.x + 30, y: at.y, button: "left", buttons: 0, clickCount: 1 });
    await frames();
  }
  beforeAll(async () => {
    await evaluate("document.querySelector('[data-shell-dialog-layers] [role=group]').style.maxHeight = '450px'");
    await scrollTo(0);
  });
  afterAll(async () => {
    await scrollTo(0);
    await evaluate("document.querySelector('[data-shell-dialog-layers] [role=group]').style.maxHeight = ''");
    for (let i = 0; i < 3; i++) await frames();
  });

  it("opens and paints only the window's part in view, and leaves the rest of it to the press outside the card", async () => {
    const a = await area();
    expect(a.scrolls).toBe(true);
    const w = await avatarWindow();
    const stop = await playButton();
    // The window runs past the scroll area's bottom edge, STOP with it.
    expect(w.y + w.height).toBeGreaterThan(a.bottom + 40);
    expect(stop.y).toBeGreaterThan(a.bottom);
    const x = w.x + w.width / 2;
    // Open above the edge, its cut there straight; its own corners still round.
    expect(await hit(x, a.bottom - 8)).toBe("overlay");
    expect(await hit(w.x + 1, a.bottom - 1)).toBe("overlay");
    expect(await hit(w.x + 1, w.y + 1)).toBe("dialog");
    // Past the edge, the scrim is drawn over the window's rest, and STOP's paint is not.
    expect(await hit(x, a.bottom + 8)).toBe("outside");
    const open = await pixel(Math.round(w.x + 20), Math.round(w.y + 60));
    const row = Math.round(stop.y + stop.height / 2);
    const scrim = await pixel(Math.round(w.x + 20), row);
    expect(scrim).not.toBe(open);
    expect(await pixel(Math.round(stop.x + stop.width / 2), row)).toBe(scrim);
    // A drag there turns nothing: it is a press outside the card, as anywhere past its edge (which this step, unlike
    // Insufficient Funds, closes on: the dialog stays).
    await evaluate("window.hands = []");
    const closes = await evaluate<number>("window.closes");
    await drag({ x: x - 40, y: a.bottom + 16 });
    expect(await evaluate("window.hands")).toEqual([]);
    expect(await evaluate("window.pressedOn")).not.toBe("overlay");
    expect(await evaluate("window.closes")).toBe(closes);
    expect(await evaluate("window.appPresses")).toBe(0);
    // Above the edge, it turns the avatar.
    await drag({ x: x - 40, y: a.bottom - 40 });
    expect(await evaluate<Array<{ dx: number }>>("window.hands.reduce((total, h) => total + h.dx, 0)")).toBe(30);
  });

  it("takes STOP only in its part in view: past the edge no hover, no hand, no press let go there; a drag under way keeps on", async () => {
    await scrollTo(0);
    const before = await playButton();
    // The scroll area's edge through STOP's middle.
    await scrollTo(before.y + before.height / 2 - (await area()).bottom);
    const a = await area();
    const stop = await stopPaint();
    expect(stop.y).toBeLessThan(a.bottom - 6);
    expect(stop.y + stop.height).toBeGreaterThan(a.bottom + 6);
    const shown = { x: stop.x + stop.width / 2, y: a.bottom - 6 };
    const hidden = { x: shown.x, y: a.bottom + 6 };
    const hovered = () => evaluate<boolean>(`(${STOP_PAINT}).hasAttribute('data-hover')`);
    const cursor = () => evaluate<string>("document.querySelector('[data-shell-dialog]').style.cursor");
    const mouse = async (type: string, at: { x: number; y: number }, buttons = 0) => {
      await page.send("Input.dispatchMouseEvent", { type, ...at, button: type === "mouseMoved" && buttons === 0 ? "none" : "left", buttons, clickCount: 1 });
      await frames();
    };
    // What a pointer the overlay holds gives: the event lands on the overlay itself, wherever the pointer is.
    const onOverlay = async (type: string, at: { x: number; y: number }) => {
      await evaluate(`document.querySelector('[data-shell-dialog]').dispatchEvent(new PointerEvent('${type}', { clientX: ${at.x}, clientY: ${at.y}, pointerId: 7, button: 0, buttons: ${type === "pointerdown" ? 1 : 0}, bubbles: true, cancelable: true }))`);
      await frames();
    };
    const closes = await evaluate<number>("window.closes");
    const playing = await evaluate<boolean>("window.playing");

    // In view, STOP's: lit, with the hand. Past the edge, the scrim's: neither.
    await mouse("mouseMoved", shown);
    expect(await hovered()).toBe(true);
    expect(await cursor()).toBe("pointer");
    await mouse("mouseMoved", hidden);
    expect(await hovered()).toBe(false);
    expect(await cursor()).toBe("");
    // A press in view, let go past the edge, isn't STOP's.
    await mouse("mouseMoved", shown);
    await mouse("mousePressed", shown, 1);
    await mouse("mouseMoved", hidden, 1);
    await mouse("mouseReleased", hidden);
    expect(await evaluate("window.playing")).toBe(playing);
    // Nor on the overlay itself there: where the pointer is decides, not only what it landed on.
    await mouse("mouseMoved", shown);
    expect(await hovered()).toBe(true);
    await onOverlay("pointermove", hidden);
    expect(await hovered()).toBe(false);
    await onOverlay("pointerdown", shown);
    await onOverlay("pointerup", hidden);
    expect(await evaluate("window.playing")).toBe(playing);
    // A press in view is STOP's, once; and once more, back.
    await press(shown.x, shown.y);
    expect(await evaluate("window.playing")).toBe(!playing);
    await press(shown.x, shown.y);
    expect(await evaluate("window.playing")).toBe(playing);

    // A drag that starts in view turns the avatar past the edge too, as it does past the window's.
    const w = await avatarWindow();
    await evaluate("window.hands = []");
    const from = { x: w.x + 40, y: a.bottom - 10 };
    await mouse("mouseMoved", from);
    await mouse("mousePressed", from, 1);
    for (let step = 1; step <= 3; step++) await mouse("mouseMoved", { x: from.x + step * 10, y: from.y + step * 10 }, 1);
    await mouse("mouseReleased", { x: from.x + 30, y: from.y + 30 });
    expect(await evaluate<number>("window.hands.reduce((total, h) => total + h.dx, 0)")).toBe(30);
    expect(await evaluate("window.closes")).toBe(closes);
    expect(await evaluate("window.appPresses")).toBe(0);
    await scrollTo(0);
  });

  it("follows the scroll: scrolled past the window's top, the cut is there, and the app still frames the whole window", async () => {
    const before = await avatarWindow();
    const a = await area();
    await scrollTo(before.y - a.top + 100);
    const w = await avatarWindow();
    // The window's top 100px are past the scroll area's top edge; its bottom is in view.
    expect(Math.abs(w.y - (a.top - 100))).toBeLessThanOrEqual(1);
    expect(w.y + w.height).toBeLessThan(a.bottom);
    const x = w.x + w.width / 2;
    expect(await hit(x, a.top + 8)).toBe("overlay");
    expect(await hit(w.x + 1, a.top + 1)).toBe("overlay");
    expect(await hit(w.x + 1, w.y + w.height - 1)).toBe("dialog");
    expect(await hit(x, a.top - 8)).toBe("outside");
    // The avatar is drawn for the whole window, part of it out of view as the rest of the card is.
    const opened = await evaluate<Box>("window.opened");
    for (const key of ["x", "y", "width", "height"] as const) expect(Math.abs(opened[key] - w[key])).toBeLessThan(0.5);
  });
});

// The compact Preview dialog, so it stands clear of a 1080px window's edges: 40px above and below, the panel 24px under
// the header, the payment options 16px under the panel and 54px each, the CTAs 24px under them. Measured between boxes,
// so no font's metrics move it.
describe("the purchase dialog with its payment options", () => {
  it("is laid out compact", async () => {
    await evaluate("window.showMethod()");
    await until("document.querySelector('[data-shell-dialog-layers] [aria-label=\"Payment method\"]') != null");
    const at = await evaluate<{ pad: [number, number]; underHeader: number; underPanel: number; underOptions: number; options: number[] }>(`(() => {
      const dialog = document.querySelector('[data-shell-dialog-layers] [role=group]');
      const scroll = dialog.querySelector(':scope > div');
      const header = dialog.querySelector('h2').parentElement;
      const panel = header.nextElementSibling;
      const options = dialog.querySelector('[aria-label="Payment method"]');
      const actions = dialog.querySelector('[data-dialog-actions]');
      const r = (el) => el.getBoundingClientRect();
      const cs = getComputedStyle(scroll);
      return {
        pad: [parseFloat(cs.paddingTop), parseFloat(cs.paddingBottom)],
        underHeader: r(panel).top - r(header).bottom,
        underPanel: r(options).top - r(panel).bottom,
        underOptions: r(actions).top - r(options).bottom,
        options: [...options.querySelectorAll('label')].map((l) => r(l).height),
      };
    })()`);
    expect(at.pad).toEqual([40, 40]);
    expect(at.underHeader).toBe(24);
    expect(at.underPanel).toBe(16);
    expect(at.underOptions).toBe(24);
    expect(at.options).toEqual([54, 54]);
  });

  it("gives a long name two lines on the card, which has no price beside the options, and keeps the panel's height", async () => {
    const LONG = "Golden Christmas Hat of the Winter Festival Limited Edition";
    const measure = () =>
      evaluate<{ name: number; clamped: boolean; panel: number; price: boolean; balance: boolean }>(`(() => {
        const dialog = document.querySelector('[data-shell-dialog-layers] [role=group]');
        const card = dialog.querySelector('[role=group]');
        const name = card.querySelector('[title]');
        return {
          name: name.getBoundingClientRect().height,
          clamped: name.scrollHeight > name.clientHeight + 1,
          panel: dialog.querySelector('h2').parentElement.nextElementSibling.getBoundingClientRect().height,
          price: card.textContent.includes('Price'),
          balance: dialog.textContent.includes('Your Balance'),
        };
      })()`);
    const short = await measure();
    expect(short.clamped).toBe(false);
    await evaluate(`window.showMethod(${JSON.stringify(LONG)})`);
    await until(`document.querySelector('[data-shell-dialog-layers] [role=group] [role=group]')?.getAttribute('aria-label') === ${JSON.stringify(LONG)}`);
    const long = await measure();
    // Two lines (the text's 2px top padding counted once), the rest cut off at the second.
    expect(long.name).toBeCloseTo(2 * short.name - 2, 0);
    expect(long.clamped).toBe(true);
    expect(long.panel).toBe(504);
    expect(long.price).toBe(false);
    expect(long.balance).toBe(false);
  });
});

describe("the purchase dialog's message steps", () => {
  /** Shows a step and waits for its title. */
  const step = async (view: object, title: string) => {
    await evaluate(`window.showStep(${JSON.stringify(view)})`);
    await until(`document.querySelector('[data-shell-dialog-layers] [role=group] h2')?.textContent === ${JSON.stringify(title)}`);
  };

  it("gives Confirm in your wallet's CANCEL and its loading button equal halves of the row, as any two buttons", async () => {
    await step({ step: "wallet", close: "Cancel" }, "Confirm in your wallet");
    const at = await evaluate<{ cancel: number; waiting: number; row: number }>(`(() => {
      const actions = document.querySelector('[data-shell-dialog-layers] [role=group] [data-dialog-actions]');
      const w = (el) => el.getBoundingClientRect().width;
      return {
        cancel: w([...actions.querySelectorAll('button')].find((b) => b.textContent === 'Cancel')),
        waiting: w(actions.querySelector('[role=status]')),
        row: w(actions),
      };
    })()`);
    expect(at.row).toBe(472);
    expect(at.cancel).toBe(224);
    expect(at.waiting).toBe(224);
  });

  it("draws Purchase in progress's and Sign in to buy's illustrations in the 60px slot above the title, where the design places them", async () => {
    const illustration = () =>
      evaluate<{ loaded: boolean; slot: [number, number]; at: [number, number, number, number] }>(`(() => {
        const img = document.querySelector('[data-shell-dialog-layers] [role=group] [aria-hidden=true] > img');
        const s = img.parentElement.getBoundingClientRect();
        const r = img.getBoundingClientRect();
        return { loaded: img.complete && img.naturalWidth > 0, slot: [s.width, s.height], at: [r.x - s.x, r.y - s.y, r.width, r.height] };
      })()`);
    for (const [view, title, at] of [
      [{ step: "pending" }, "Purchase in progress", [0, 0, 60, 60]],
      [{ step: "signIn" }, "Sign in to buy", [1, 0, 59, 61]],
    ] as const) {
      await step(view, title);
      await until("document.querySelector('[data-shell-dialog-layers] [role=group] [aria-hidden=true] > img')?.complete");
      const drawn = await illustration();
      expect(drawn.loaded).toBe(true);
      expect(drawn.slot).toEqual([60, 60]);
      expect(drawn.at).toEqual(at);
    }
  });
});
