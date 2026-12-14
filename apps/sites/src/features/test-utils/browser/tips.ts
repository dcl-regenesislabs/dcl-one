// Reading the currency tips in a real browser: what is drawn, whether it is on top, and where it sits by its mark.
import type { browserPage, Point } from "./harness";

type Page = ReturnType<typeof browserPage>;

const move = (page: Page, point: Point) => page.send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });

/** The text of every tip drawn and visible on the page. */
export const visibleTips = (page: Page) =>
  page.evaluate<string[]>(`[...document.querySelectorAll('[role=tooltip]')]
    .filter((tip) => tip.getClientRects().length && tip.checkVisibility({ opacityProperty: true, visibilityProperty: true }))
    .map((tip) => tip.textContent)`);

/**
 * Whether the tip drawn is the topmost thing at its own centre: not behind a dialog or under its backdrop. A tip takes
 * no pointer, so it takes the hit only for this read, and gives it back before anything else happens.
 */
export const tipOnTop = (page: Page) =>
  page.evaluate<boolean>(`(() => {
    const tip = document.querySelector('[role=tooltip]');
    const r = tip.getBoundingClientRect();
    const was = tip.style.pointerEvents;
    tip.style.pointerEvents = 'auto';
    const hit = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2);
    tip.style.pointerEvents = was;
    return tip === hit || tip.contains(hit);
  })()`);

/**
 * Where the tip sits against the mark `selector` names: the gap between the tip's near edge and the mark (above or
 * below it), and how far their horizontal centres are apart.
 */
export const tipPlacement = (page: Page, selector: string) =>
  page.evaluate<{ gap: number; offset: number }>(`(() => {
    const tip = document.querySelector('[role=tooltip]').getBoundingClientRect();
    const mark = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
    const gap = tip.bottom <= mark.top ? mark.top - tip.bottom : tip.top - mark.bottom;
    const offset = Math.abs(tip.x + tip.width / 2 - (mark.x + mark.width / 2));
    return { gap: Math.round(gap * 100) / 100, offset: Math.round(offset * 100) / 100 };
  })()`);

/** Moves the pointer off every mark, to `away`, and waits until no tip is drawn. */
export async function leaveMarks(page: Page, away: Point = { x: 1010, y: 10 }) {
  await move(page, away);
  await page.until("document.querySelectorAll('[role=tooltip]').length === 0");
}

/** Moves the pointer onto the centre of the mark `selector` names, as a person's pointer would, and says what is there. */
export async function hoverMark(page: Page, selector: string, away?: Point) {
  const point = await page.center(selector);
  // Off the marks first, so each hover is a fresh entry.
  await leaveMarks(page, away);
  await move(page, point);
  // The mark or one of its shapes: an svg's paths take the hit.
  const hit = await page.evaluate<string | true>(`(() => {
    const mark = document.querySelector(${JSON.stringify(selector)});
    const at = document.elementFromPoint(${point.x}, ${point.y});
    return mark === at || mark.contains(at) || (at ? at.outerHTML.slice(0, 160) : "nothing");
  })()`);
  // Long enough for a tip that opens at once to be drawn, and for one that never opens to stay closed.
  await page.evaluate("new Promise((r) => setTimeout(r, 150)).then(() => new Promise((r) => requestAnimationFrame(r))).then(() => true)");
  return { point, hit, tips: await visibleTips(page) };
}

/** Presses and releases Escape, as a keyboard does, then lets two frames go by. */
export async function pressEscape(page: Page) {
  const key = { key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 };
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...key });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
  await page.evaluate("new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))).then(() => true)");
}
