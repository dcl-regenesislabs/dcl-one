// @vitest-environment node
// A suggested row's skeleton in a browser: it grows by what the reason (the card's note) adds to a card where the note
// shows at rest, so the row doesn't jump when it lands (suggestedSkeleton.browser.tsx).
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/discovery/components/suggestedSkeleton.browser.tsx", { aliases: true });
beforeAll(page.open, 120_000);
afterAll(page.close);

async function noteRoom(width: number, touch: boolean) {
  await page.send("Emulation.setDeviceMetricsOverride", { width, height: 1400, deviceScaleFactor: 1, mobile: false });
  await page.send("Emulation.setTouchEmulationEnabled", touch ? { enabled: true, maxTouchPoints: 1 } : { enabled: false });
  await page.load();
  await page.until(`!!document.querySelector('[data-testid="card-note"]') && document.fonts.status === "loaded"`);
  return page.evaluate<{ card: number; skeleton: number }>(`(() => {
    const h = (track) => document.querySelector('[data-track="' + track + '"]').getBoundingClientRect().height;
    return { card: h("card-note") - h("card"), skeleton: h("skeleton-note") - h("skeleton") };
  })()`);
}

describe("a suggested row's skeleton", () => {
  it.each([
    ["a desktop, where the note waits for hover (its cell keeps the room)", 1280, false],
    ["a touch screen, where the note always shows on one line", 1280, true],
    ["a phone, where the note takes two lines", 390, true],
  ])("on %s: grows by the note's room, as a card does", async (_, width, touch) => {
    const room = await noteRoom(width as number, touch as boolean);
    expect(room.skeleton).toBeCloseTo(room.card, 0);
  }, 90_000);
});
