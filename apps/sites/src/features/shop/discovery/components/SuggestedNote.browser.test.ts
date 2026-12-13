// @vitest-environment node
// A suggested card's note (its reason) in a browser, as decentraland.org's suggested cards draw it: hidden at rest
// where the card can be hovered, shown under the creator on hover, the card growing by its line into room its cell
// keeps, so the rail does not move (suggestedNote.browser.tsx).
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/discovery/components/suggestedNote.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

type State = { card: number; cell: number; track: number; note: string; creator: string; noteBottom: number | null; actionsTop: number };

async function state(): Promise<State> {
  return page.evaluate<State>(`(() => {
    const card = document.querySelector('[data-cell="1"] [data-testid="card"]');
    const top = card.getBoundingClientRect().top;
    const note = card.querySelector('[data-testid="card-note"]');
    const creator = card.querySelector('[class*="_creator_"]');
    const actions = card.querySelector('button').parentElement;
    const shown = getComputedStyle(note).display;
    return {
      card: Math.round(card.getBoundingClientRect().height),
      cell: Math.round(document.querySelector('[data-cell="1"]').getBoundingClientRect().height),
      track: Math.round(document.querySelector('[data-track]').getBoundingClientRect().height),
      note: shown,
      creator: getComputedStyle(creator).opacity,
      noteBottom: shown === 'none' ? null : Math.round(note.getBoundingClientRect().bottom - top),
      actionsTop: Math.round(actions.getBoundingClientRect().top - top),
    };
  })()`);
}

async function open(width: number, touch: boolean) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
  await page.send("Emulation.setTouchEmulationEnabled", touch ? { enabled: true, maxTouchPoints: 1 } : { enabled: false });
  await page.load();
  await page.until(`document.querySelectorAll('[data-testid="card-note"]').length === 3 && document.fonts.status === "loaded"`);
}

async function hover(x: number, y: number) {
  await page.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  await page.evaluate("new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))");
  await page.evaluate("Promise.all(document.getAnimations().map((a) => a.finished))");
}

describe("when the card can be hovered", () => {
  it("should show the note only on hover, under the creator that stays, the card growing into its cell's room", async () => {
    await open(1280, false);
    await hover(5, 5);
    const rest = await state();
    expect(rest.note).toBe("none");
    const box = await page.evaluate<{ x: number; y: number }>(`(() => { const r = document.querySelector('[data-cell="1"] [data-testid="card"]').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + 100 }; })()`);
    await hover(box.x, box.y);
    const hovered = await state();
    expect(hovered.note).toBe("flex");
    expect(hovered.creator).toBe("1");
    expect(hovered.card - rest.card).toBe(33);
    // 6px over the actions, as decentraland.org's.
    expect(hovered.actionsTop - (hovered.noteBottom ?? 0)).toBe(6);
    // The cell kept the room the card grew into: neither it nor the rail moved.
    expect(hovered.cell).toBe(rest.cell);
    expect(hovered.track).toBe(rest.track);
  }, 90_000);
});

describe("when nothing hovers", () => {
  it("should always show the note, the cell keeping no extra room", async () => {
    await open(1280, true);
    const shown = await state();
    expect(shown.note).toBe("flex");
    expect(shown.cell).toBe(shown.card);
  }, 90_000);
});
