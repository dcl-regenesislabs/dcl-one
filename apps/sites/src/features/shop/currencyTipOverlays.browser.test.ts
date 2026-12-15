// @vitest-environment node
// The currency tips inside the Shop's and the Creators' overlays: the checkout shell (the shared Modal's purchase
// layout), the Creators modal, the Creators sale dialog and the cart drawer (a modal <dialog>, in the top layer). Each
// draws its tips into itself, above the page, and its Escape closes an open tip before the overlay; only a real browser
// stacks and draws them.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../test-utils/browser/harness";
import { hoverMark, leaveMarks, pressEscape, tipOnTop, tipPlacement, visibleTips } from "../test-utils/browser/tips";

const page = browserPage("/src/features/shop/currencyTipOverlays.browser.tsx", {
  // library/ has no node_modules: viem and zod resolve to Sites' copies. The checkout's module reaches @dcl/schemas,
  // which ships CommonJS.
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "@tanstack/react-query", "viem", "zod", "@dcl/schemas"],
});
beforeAll(async () => {
  await page.open();
  await page.load();
}, 120_000);
afterAll(page.close);

let loads = 0;

type Overlay = "checkout" | "creators" | "sale" | "drawer";

/** Loads the fixture with `overlay` open (and `extra`, such as `busy=1`), as a new document. */
async function visit(overlay: Overlay, extra = "") {
  const state = `overlay=${overlay}${extra ? `&${extra}` : ""}&load=${++loads}`;
  await page.evaluate(`(sessionStorage.setItem("fixture", ${JSON.stringify(state)}), true)`);
  await page.load();
  await page.until(`document.documentElement.dataset.fixture === ${JSON.stringify(state)}`);
  await page.evaluate("document.fonts.ready.then(() => true)");
  if (overlay === "sale" && !extra.includes("step=form")) {
    // The sale dialog's amounts are on its review: a discount picked, then Continue.
    await page.press(await page.center("[data-testid=creator-sale-pct-30]"));
    await page.press(await page.center("[data-testid=creator-sale-continue]"));
    await page.until("document.querySelector('[data-testid=creator-sale-review]') !== null");
  }
  await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished)).then(() => true)");
}

const HOSTS: { overlay: Overlay; root: string; mark: string; name: string }[] = [
  { overlay: "checkout", root: "[data-testid=checkout]", mark: "[data-testid=checkout-balance] img", name: "Credits" },
  { overlay: "creators", root: "[data-testid=creators-modal]", mark: "[data-testid=creators-price] [data-sale-icon]", name: "Credits" },
  { overlay: "sale", root: "[data-testid=creator-sale-review]", mark: "[data-testid=review-now] [data-sale-icon]", name: "Credits" },
  { overlay: "drawer", root: "[data-testid=cart-drawer][open]", mark: "[data-testid=cart-drawer-total] .shop-price__mark", name: "Credits" },
];

/** The focused element, as a short description. */
const focused = () =>
  page.evaluate<string>(
    "(() => { const a = document.activeElement; return a ? [a.tagName.toLowerCase(), a.dataset.testid ?? a.getAttribute('aria-label') ?? ''].join(' ') : 'none' })()",
  );
const isOpen = (root: string) => page.evaluate<boolean>(`document.querySelector(${JSON.stringify(root)}) !== null`);
const closes = () => page.evaluate<string | null>("document.documentElement.dataset.closed ?? null");

/** Presses Tab (or Shift+Tab), as a keyboard does: focus moves, and the page fires its focus events. */
async function tab(shift = false) {
  const key = { key: "Tab", code: "Tab", windowsVirtualKeyCode: 9, modifiers: shift ? 8 : 0 };
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...key });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
}

describe.each(HOSTS)("a currency tip in the $overlay overlay", ({ overlay, root, mark, name }) => {
  it("draws one tip, above the overlay and beside its mark", async () => {
    await visit(overlay);
    const { hit, tips } = await hoverMark(page, mark);
    expect(hit, "the mark is the element under its own centre").toBe(true);
    expect(tips).toEqual([name]);
    expect(await tipOnTop(page)).toBe(true);
    const { gap, offset } = await tipPlacement(page, mark);
    expect(gap).toBeGreaterThanOrEqual(2);
    expect(gap).toBeLessThanOrEqual(12);
    expect(offset).toBeLessThanOrEqual(1);
    expect(await page.evaluate<string[]>("window.requests")).toEqual([]);
  }, 30_000);

  it("closes the tip alone on the first Escape, focus kept, and the overlay on the next", async () => {
    await visit(overlay);
    await hoverMark(page, mark);
    const before = await focused();
    await pressEscape(page);
    expect(await visibleTips(page)).toEqual([]);
    expect(await isOpen(root)).toBe(true);
    expect(await closes()).toBe(null);
    expect(await focused()).toBe(before);
    await pressEscape(page);
    expect(await closes()).toBe("1");
  }, 30_000);

  it("leaves no tip holding Escape once the pointer has left its mark", async () => {
    await visit(overlay);
    await hoverMark(page, mark);
    await leaveMarks(page, await page.center(root));
    await pressEscape(page);
    expect(await closes()).toBe("1");
  }, 30_000);
});

describe("a cart drawer whose focused line is removed", () => {
  const drawer = HOSTS[3]!;
  const remove = (name: string) => `[data-testid=cart-drawer] button[aria-label='Remove ${name}']`;
  const gone = (name: string) => page.until(`document.querySelector(${JSON.stringify(remove(name))}) === null`);

  it("keeps focus in the drawer, on the next line's Remove, so every Escape meets an open tip first", async () => {
    await visit("drawer", "lines=2");
    await page.press(await page.center(remove("Shoe")));
    await gone("Shoe");
    expect(await focused()).toBe("button Remove Rainbow Hat");
    // Two tips dismissed in a row, with no click or typing between them: a cancel the browser would no longer let the
    // drawer refuse never comes into it.
    for (let round = 1; round <= 2; round++) {
      const { tips } = await hoverMark(page, drawer.mark);
      expect(tips, `round ${round}`).toEqual(["Credits"]);
      await pressEscape(page);
      expect(await visibleTips(page), `round ${round}`).toEqual([]);
      expect(await isOpen(drawer.root), `round ${round}`).toBe(true);
      expect(await closes(), `round ${round}`).toBe(null);
    }
    await leaveMarks(page);
    await pressEscape(page);
    await page.until("document.documentElement.dataset.closed !== undefined");
    expect(await closes()).toBe("1");
    expect(await isOpen(drawer.root)).toBe(false);
  }, 30_000);

  it("moves focus to the previous line's Remove when the last line goes", async () => {
    await visit("drawer", "lines=2");
    await page.press(await page.center(remove("Rainbow Hat")));
    await gone("Rainbow Hat");
    expect(await focused()).toBe("button Remove Shoe");
  }, 30_000);

  it("moves focus to Close when the only line goes, and the next Escape closes the drawer once", async () => {
    await visit("drawer", "lines=2");
    await page.press(await page.center(remove("Shoe")));
    await gone("Shoe");
    await page.press(await page.center(remove("Rainbow Hat")));
    await gone("Rainbow Hat");
    await page.until("document.querySelector('[data-testid=cart-drawer-empty]') !== null");
    expect(await focused()).toBe("button Close");
    await pressEscape(page);
    await page.until("document.documentElement.dataset.closed !== undefined");
    expect(await closes()).toBe("1");
  }, 30_000);

  it("still closes the tip alone when focus has left for the page by some other way", async () => {
    await visit("drawer", "lines=2");
    // A press on the drawer's text is a user activation, which lets the drawer refuse one cancel, and focuses the
    // dialog; focus then leaves it, and the press reaches the dialog only as its cancel.
    await page.press(await page.center("[data-testid=cart-drawer] h2"));
    await page.evaluate("(document.activeElement.blur(), true)");
    expect(await focused()).toBe("body ");
    const { tips } = await hoverMark(page, drawer.mark);
    expect(tips).toEqual(["Credits"]);
    await pressEscape(page);
    expect(await visibleTips(page)).toEqual([]);
    expect(await isOpen(drawer.root)).toBe(true);
    expect(await closes()).toBe(null);
    await pressEscape(page);
    await page.until("document.documentElement.dataset.closed !== undefined");
    expect(await closes()).toBe("1");
  }, 30_000);

  it("leaves focus on Close when a line it has left goes", async () => {
    await visit("drawer", "lines=2");
    expect(await focused()).toBe("button Close");
    await tab();
    expect(await focused()).toBe("button Remove Shoe");
    await tab(true);
    expect(await focused()).toBe("button Close");
    // Removed while focus is elsewhere, as another tab's cart change would: no press moves focus.
    await page.evaluate(`(document.querySelector(${JSON.stringify(remove("Shoe"))}).click(), true)`);
    await gone("Shoe");
    expect(await focused()).toBe("button Close");
  }, 30_000);

  it("leaves focus on another line's Remove when a line goes", async () => {
    await visit("drawer", "lines=2");
    await tab();
    await tab();
    expect(await focused()).toBe("button Remove Rainbow Hat");
    await page.evaluate(`(document.querySelector(${JSON.stringify(remove("Shoe"))}).click(), true)`);
    await gone("Shoe");
    expect(await focused()).toBe("button Remove Rainbow Hat");
  }, 30_000);
});

describe("a cart drawer whose focused stepper reaches its limit", () => {
  const drawer = HOSTS[3]!;
  const step = (which: "Decrease" | "Increase") => `[data-testid=cart-drawer] button[aria-label='${which} quantity of Mint Cap']`;
  const disabled = (selector: string) => page.until(`document.querySelector(${JSON.stringify(selector)})?.disabled === true`);

  /** Two tips dismissed in a row with no click or typing between them, each leaving the drawer open; then it closes once. */
  async function tipsFirstThenTheDrawer() {
    for (let round = 1; round <= 2; round++) {
      const { tips } = await hoverMark(page, drawer.mark);
      expect(tips, `round ${round}`).toEqual(["Credits"]);
      await pressEscape(page);
      expect(await visibleTips(page), `round ${round}`).toEqual([]);
      expect(await isOpen(drawer.root), `round ${round}`).toBe(true);
      expect(await closes(), `round ${round}`).toBe(null);
    }
    await leaveMarks(page);
    await pressEscape(page);
    await page.until("document.documentElement.dataset.closed !== undefined");
    expect(await closes()).toBe("1");
    expect(await isOpen(drawer.root)).toBe(false);
  }

  it("moves focus to Increase when Decrease reaches one copy", async () => {
    await visit("drawer", "lines=mint");
    await page.press(await page.center(step("Decrease")));
    await disabled(step("Decrease"));
    expect(await focused()).toBe("button Increase quantity of Mint Cap");
    await tipsFirstThenTheDrawer();
  }, 30_000);

  it("moves focus to Decrease when Increase reaches the stock", async () => {
    await visit("drawer", "lines=mint");
    await page.press(await page.center(step("Increase")));
    await disabled(step("Increase"));
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    await tipsFirstThenTheDrawer();
  }, 30_000);

  it("moves focus to the line's Remove when both steppers are at their limits", async () => {
    // Two copies against a stock of one: Increase starts disabled, and Decrease reaches one.
    await visit("drawer", "lines=mint&cap=1");
    await page.press(await page.center(step("Decrease")));
    await disabled(step("Decrease"));
    expect(await focused()).toBe("button Remove Mint Cap");
    await tipsFirstThenTheDrawer();
  }, 30_000);

  it("leaves focus where it moved when a stepper it has left reaches its limit", async () => {
    await visit("drawer", "lines=mint");
    await tab();
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    await tab();
    expect(await focused()).toBe("button Increase quantity of Mint Cap");
    await tab();
    expect(await focused()).toBe("button Remove Mint Cap");
    // The last stepper focus left reaches the stock with no press, as another tab's cart change would.
    await page.evaluate(`(document.querySelector(${JSON.stringify(step("Increase"))}).click(), true)`);
    await disabled(step("Increase"));
    expect(await focused()).toBe("button Remove Mint Cap");
  }, 30_000);
});

describe("a cart drawer under a held key", () => {
  const step = (which: "Decrease" | "Increase") => `[data-testid=cart-drawer] button[aria-label='${which} quantity of Mint Cap']`;
  const remove = (name: string) => `[data-testid=cart-drawer] button[aria-label='Remove ${name}']`;
  const quantity = () => page.evaluate<number | null>(`(() => { const q = document.querySelector(${JSON.stringify(`${step("Decrease")} + span`)}); return q ? Number(q.textContent) : null })()`);
  const present = (name: string) => page.evaluate<boolean>(`document.querySelector(${JSON.stringify(remove(name))}) !== null`);
  const frames = () => page.evaluate("new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))).then(() => true)");
  // No native key code: it is the platform's own (on macOS 16 is no Shift, and pressing it opened a Chrome page).
  const ENTER = { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r", unmodifiedText: "\r" };
  const SPACE = { key: " ", code: "Space", windowsVirtualKeyCode: 32, text: " ", unmodifiedText: " " };
  /** A key going down: fresh, or one of a held key's repeats (`autoRepeat`, as the keyboard sends them). */
  async function down(key: typeof ENTER, repeat = false) {
    await page.send("Input.dispatchKeyEvent", { type: "keyDown", ...key, autoRepeat: repeat });
    await frames();
  }
  /** Shift pressed and let go, as a modifier is: a raw keydown with no text, then its keyup. */
  async function shift() {
    const key = { key: "Shift", code: "ShiftLeft", windowsVirtualKeyCode: 16 };
    await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...key, modifiers: 8 });
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...key });
    await frames();
  }
  async function up(key: typeof ENTER) {
    await page.send("Input.dispatchKeyEvent", { type: "keyUp", key: key.key, code: key.code, windowsVirtualKeyCode: key.windowsVirtualKeyCode });
    await frames();
  }

  it("stops at one copy under a held Enter on Decrease: focus moves to Increase, the repeats change nothing, and a fresh press still counts", async () => {
    await visit("drawer", "lines=mint");
    await tab();
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    await down(ENTER);
    expect(await quantity()).toBe(1);
    expect(await focused()).toBe("button Increase quantity of Mint Cap");
    for (let n = 1; n <= 4; n++) {
      await down(ENTER, true);
      expect(await quantity(), `repeat ${n}`).toBe(1);
      expect(await focused(), `repeat ${n}`).toBe("button Increase quantity of Mint Cap");
    }
    // The release never comes (a lost keyup): the next fresh press is still a press, and its own repeats count, up to
    // the stock, where focus moves on again.
    await down(ENTER);
    expect(await quantity()).toBe(2);
    await down(ENTER, true);
    expect(await quantity()).toBe(3);
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    await down(ENTER, true);
    expect(await quantity()).toBe(3);
    await up(ENTER);
    // Tab and Escape still work as before.
    await tab();
    expect(await focused()).toBe("button Remove Mint Cap");
    await pressEscape(page);
    await page.until("document.documentElement.dataset.closed !== undefined");
    expect(await closes()).toBe("1");
  }, 30_000);

  it.each([
    ["one copy", 1],
    ["one below the stock", 3],
  ])("raises from %s under a held Enter on Increase, stops at the stock, and the repeats past it change nothing", async (_name, from) => {
    await visit("drawer", `lines=mint&qty=${from}&cap=4`);
    // At one copy Decrease is disabled, and Tab passes it.
    for (let n = 0; n < 3 && (await focused()) !== "button Increase quantity of Mint Cap"; n++) await tab();
    expect(await focused()).toBe("button Increase quantity of Mint Cap");
    await down(ENTER);
    // The stepper it started on repeats as a held key does, up to the stock.
    for (let n = 1; n < 4 - from; n++) await down(ENTER, true);
    expect(await quantity()).toBe(4);
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    for (let n = 1; n <= 4; n++) {
      await down(ENTER, true);
      expect(await quantity(), `repeat ${n}`).toBe(4);
      expect(await focused(), `repeat ${n}`).toBe("button Decrease quantity of Mint Cap");
    }
    await up(ENTER);
    await down(ENTER);
    await up(ENTER);
    expect(await quantity()).toBe(3);
  }, 30_000);

  it("never presses Remove under a held Enter when both steppers reach their limits; a fresh press does", async () => {
    // Two copies against a stock of one: Increase starts disabled, and Decrease reaches one.
    await visit("drawer", "lines=mint&cap=1");
    await tab();
    expect(await focused()).toBe("button Decrease quantity of Mint Cap");
    await down(ENTER);
    expect(await focused()).toBe("button Remove Mint Cap");
    for (let n = 1; n <= 4; n++) {
      await down(ENTER, true);
      expect(await present("Mint Cap"), `repeat ${n}`).toBe(true);
    }
    expect(await quantity()).toBe(1);
    await up(ENTER);
    await down(ENTER);
    await up(ENTER);
    expect(await present("Mint Cap")).toBe(false);
    expect(await focused()).toBe("button Close");
  }, 30_000);

  it("removes one line per held Enter: the repeats never press the next line's Remove, nor Close after the last", async () => {
    await visit("drawer", "lines=2");
    await tab();
    expect(await focused()).toBe("button Remove Shoe");
    await down(ENTER);
    expect(await present("Shoe")).toBe(false);
    expect(await focused()).toBe("button Remove Rainbow Hat");
    for (let n = 1; n <= 2; n++) {
      await down(ENTER, true);
      expect(await present("Rainbow Hat"), `repeat ${n}`).toBe(true);
    }
    // Another key pressed and let go while Enter stays held (a Shift) is no fresh Enter: the repeats still press nothing.
    await shift();
    expect(await focused()).toBe("button Remove Rainbow Hat");
    for (let n = 3; n <= 5; n++) {
      await down(ENTER, true);
      expect(await present("Rainbow Hat"), `repeat ${n}`).toBe(true);
    }
    await up(ENTER);
    await down(ENTER);
    expect(await present("Rainbow Hat")).toBe(false);
    expect(await focused()).toBe("button Close");
    for (let n = 1; n <= 4; n++) await down(ENTER, true);
    expect(await isOpen("[data-testid=cart-drawer][open]")).toBe(true);
    expect(await closes()).toBe(null);
    await up(ENTER);
  }, 30_000);

  it("acts once for a held Space, on its release, as a button does", async () => {
    await visit("drawer", "lines=mint");
    await tab();
    await down(SPACE);
    for (let n = 1; n <= 4; n++) await down(SPACE, true);
    expect(await quantity()).toBe(2);
    await up(SPACE);
    expect(await quantity()).toBe(1);
    expect(await focused()).toBe("button Increase quantity of Mint Cap");
    await down(SPACE);
    await up(SPACE);
    expect(await quantity()).toBe(2);
  }, 30_000);
});

describe("the sale form's tips with its calendar open", () => {
  const range = "[data-testid=creator-sale-range-picker]";
  const form = "[data-testid=creator-sale-modal]";
  const mark = "[data-testid=creator-sale-preview-now] [data-sale-icon]";
  const has = (selector: string) => page.evaluate<boolean>(`document.querySelector(${JSON.stringify(selector)}) !== null`);

  const settled = () =>
    page.evaluate("new Promise((r) => setTimeout(r, 300)).then(() => Promise.all(document.getAnimations().map((a) => a.finished))).then(() => true)");

  async function openCalendar() {
    await visit("sale", "step=form");
    await page.press(await page.center("[data-testid=creator-sale-pct-30]"));
    await page.press(await page.center("[data-testid=creator-sale-when]"));
    await page.until(`document.querySelector(${JSON.stringify(range)}) !== null`);
    await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished)).then(() => true)");
  }

  it("closes an open tip on the first Escape, the calendar on the next, and keeps the form", async () => {
    await openCalendar();
    const inCalendar = await focused();
    const { hit, tips } = await hoverMark(page, mark);
    expect(hit, "the mark is the element under its own centre").toBe(true);
    expect(tips).toEqual(["Credits"]);
    await pressEscape(page);
    expect(await visibleTips(page)).toEqual([]);
    // A closing calendar folds away before it leaves: only once nothing is moving does "still there" mean open.
    await settled();
    expect(await has(range)).toBe(true);
    expect(await page.evaluate<string | null>("document.querySelector('[data-testid=creator-sale-when]').getAttribute('aria-expanded')")).toBe("true");
    expect(await focused()).toBe(inCalendar);
    await pressEscape(page);
    await page.until(`document.querySelector(${JSON.stringify(range)}) === null`);
    expect(await has(form)).toBe(true);
    expect(await closes()).toBe(null);
    // The calendar hands focus back to its trigger, as it does with no tip.
    await page.until("document.activeElement?.dataset.testid === 'creator-sale-when'");
  }, 30_000);

  it("still closes the calendar on the first Escape with no tip open, and keeps the form", async () => {
    await openCalendar();
    await pressEscape(page);
    await page.until(`document.querySelector(${JSON.stringify(range)}) === null`);
    expect(await has(form)).toBe(true);
    expect(await closes()).toBe(null);
    await page.until("document.activeElement?.dataset.testid === 'creator-sale-when'");
  }, 30_000);
});

describe("an overlay's controls with its tips", () => {
  it("still pays from the checkout after a tip has shown", async () => {
    await visit("checkout");
    await hoverMark(page, HOSTS[0]!.mark);
    await page.press(await page.center("[data-testid=checkout-pay]"));
    await page.until("document.querySelector('[data-testid=checkout-pay]').dataset.paid === '1'");
    expect(await isOpen(HOSTS[0]!.root)).toBe(true);
  }, 30_000);

  it("still presses the Creators modal's action after a tip has shown", async () => {
    await visit("creators");
    await hoverMark(page, HOSTS[1]!.mark);
    await page.press(await page.center("[data-testid=creators-action]"));
    await page.until("document.querySelector('[data-testid=creators-action]').dataset.pressed === '1'");
    expect(await isOpen(HOSTS[1]!.root)).toBe(true);
  }, 30_000);

  it("still goes back from the sale review after a tip has shown", async () => {
    await visit("sale");
    await hoverMark(page, HOSTS[2]!.mark);
    await page.press(await page.center("[data-testid=creator-sale-back]"));
    await page.until("document.querySelector('[data-testid=creator-sale-modal]') !== null");
  }, 30_000);

  it("still closes the checkout from its backdrop after a tip has shown", async () => {
    await visit("checkout");
    await hoverMark(page, HOSTS[0]!.mark);
    // The page's corner, outside the dialog's card: the backdrop. A purchase in flight keeps it open
    // (CheckoutDialog.browser.test.ts).
    await page.press({ x: 4, y: 4 });
    await page.until("document.documentElement.dataset.closed === '1'");
    expect(await isOpen(HOSTS[0]!.root)).toBe(false);
  }, 30_000);

  it("still closes the drawer from its button after a tip has shown", async () => {
    await visit("drawer");
    await hoverMark(page, HOSTS[3]!.mark);
    await page.press(await page.center("[data-testid=cart-drawer] button[aria-label=Close]"));
    await page.until("document.documentElement.dataset.closed === '1'");
  }, 30_000);
});

describe("an overlay that refuses to close", () => {
  it("closes the checkout's tip on Escape, and the next Escape still meets the purchase in flight", async () => {
    await visit("checkout", "busy=1");
    await hoverMark(page, HOSTS[0]!.mark);
    await pressEscape(page);
    expect(await visibleTips(page)).toEqual([]);
    expect(await closes()).toBe(null);
    await pressEscape(page);
    // Not even asked: the dialog stays while the purchase runs.
    expect(await closes()).toBe(null);
    expect(await isOpen(HOSTS[0]!.root)).toBe(true);
  }, 30_000);


  it("closes the Creators modal's tip on Escape, and the next Escape still meets the submit in flight", async () => {
    await visit("creators", "locked=1");
    await hoverMark(page, HOSTS[1]!.mark);
    await pressEscape(page);
    expect(await visibleTips(page)).toEqual([]);
    await pressEscape(page);
    expect(await closes()).toBe(null);
    expect(await isOpen(HOSTS[1]!.root)).toBe(true);
  }, 30_000);
});
