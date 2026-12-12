// @vitest-environment node
// The NAME field and CLAIM NAME keep their place whatever the field says under it: the space of a taken NAME's error
// and its MAKE OFFER (Figma names-hero 4677:82378) is kept in every state. Measured in Chrome or Chromium, as jsdom
// has no layout, at large desktop, desktop, a phone and the narrowest phone.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/names/namesHero.browser.tsx", {
  // library/ has no node_modules: viem resolves to Sites' copy.
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "viem", "zod"],
});
const { evaluate, until } = page;
beforeAll(page.open, 120_000);
afterAll(page.close);

const STATES = ["idle", "typing", "checking", "available", "invalid", "shortIdle", "taken", "takenWithoutMarketplace", "banned", "error"];

type Box = { left: number; top: number; width: number; height: number };
type Layout = {
  field: Box;
  claim: Box;
  claimBlock: number;
  claimDisabled: boolean;
  controls: string[];
  claimFollowsLine: boolean;
  /** Where the white field starts, inside the ring's box, and where the counter's text starts, while it shows. */
  whiteFieldLeft: number;
  counterLeft: number | null;
  /** The Credits coin's width on CLAIM NAME. */
  coin: number;
};

/** The field's box (its ring's), CLAIM NAME's, the claim block's height, the controls under the field and the counter. */
const MEASURE = `(() => {
  const input = document.querySelector('input[aria-label="Search for a NAME"]');
  const field = input.closest("label");
  const claim = document.querySelector('[data-testid="names-claim"]');
  const form = claim.closest("form");
  const box = (e) => { const r = e.getBoundingClientRect(); return { left: r.left, top: r.top + scrollY, width: r.width, height: r.height }; };
  const controls = [...form.querySelectorAll("a, button")].filter((e) => e !== claim);
  const counter = [...form.querySelectorAll("span")].find((e) => /^\\d+\\/\\d+$/.test(e.textContent));
  const text = document.createRange();
  if (counter) text.selectNodeContents(counter);
  return {
    field: box(field),
    claim: box(claim),
    claimBlock: form.getBoundingClientRect().height,
    claimDisabled: claim.disabled,
    controls: controls.map((e) => e.textContent.trim()),
    claimFollowsLine: controls.every((e) => e.compareDocumentPosition(claim) & Node.DOCUMENT_POSITION_FOLLOWING),
    whiteFieldLeft: field.firstElementChild.getBoundingClientRect().left,
    counterLeft: counter ? text.getBoundingClientRect().left : null,
    coin: claim.querySelector("img").getBoundingClientRect().width,
  };
})()`;

async function show(state: string): Promise<Layout> {
  await evaluate(`showState(${JSON.stringify(state)})`);
  await until(`document.querySelector('[data-state="${state}"]')`);
  await evaluate(state === "typing" ? `document.querySelector("input").focus()` : `document.activeElement?.blur()`);
  await until("true");
  return evaluate<Layout>(MEASURE);
}

describe.each([
  // [viewport, width, height, the claim block's height in the Figma frame at that width, CLAIM NAME's height and coin]
  ["large desktop", 1920, 1080, 113, 48, 16],
  ["desktop", 1280, 800, 113, 48, 16],
  ["phone", 390, 844, 201, 56, 20],
  ["narrowest phone", 320, 640, null, 56, 20],
] as const)("the NAME field at %s (%i px)", (_, width, height, figmaBlock, ctaHeight, coin) => {
  it("keeps the field and CLAIM NAME in place in every state, and CLAIM NAME disabled while a control is under the field", async () => {
    await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await page.load();
    await until(`document.querySelector('[data-state="idle"]')`);
    // Inter is a Git LFS file, which a checkout may not have: the text then falls back to another font, which wraps
    // the error elsewhere on a phone, but must still leave the field and CLAIM NAME in place.
    const inter = await evaluate<boolean>(
      `Promise.allSettled(['400 14px Inter', '600 14px Inter', '700 16px Inter'].map((f) => document.fonts.load(f)))` +
        `.then(() => [...document.fonts].some((f) => f.family.replace(/["']/g, "") === "Inter" && f.status === "loaded"))`,
    );
    const idle = await show("idle");
    expect(idle.field.height).toBe(56);
    // CLAIM NAME is Figma's lg button in the field's row on desktop and the xl one under it on a phone, sized by CSS so
    // the server's HTML already has it.
    expect(idle.claim.height).toBe(ctaHeight);
    expect(idle.coin).toBe(coin);
    // The taken frame's block: 113 px on desktop (the 56 px field, then the error and MAKE OFFER), 201 px on the phone
    // (the error on two lines, then CLAIM NAME, 56 px, under them).
    if (figmaBlock !== null && (inter || width > 1023)) expect(idle.claimBlock).toBe(figmaBlock);
    for (const state of STATES) {
      const layout = await show(state);
      expect.soft(layout.field, state).toEqual(idle.field);
      expect.soft(layout.claim, state).toEqual(idle.claim);
      expect.soft(layout.claimBlock, state).toBe(idle.claimBlock);
      // The counter starts at the white field's edge, 4px in from the ring's box.
      if (layout.counterLeft !== null) expect.soft(layout.counterLeft, state).toBe(layout.whiteFieldLeft);
      // MAKE OFFER and TRY AGAIN sit between the field and CLAIM NAME in the reading order, where CLAIM NAME can't
      // be reached: it is disabled whenever one of them is there.
      if (layout.controls.length > 0) {
        expect.soft(layout.claimDisabled, state).toBe(true);
        expect.soft(layout.claimFollowsLine, state).toBe(true);
      }
    }
  }, 60_000);
});

type Stage = {
  /** The hero's content width (inside its padding), and the avatar column's width. */
  heroInner: number;
  column: number;
  /** The crop's box, and its centre's offset from the column's and from the hero's. */
  crop: { width: number; height: number; centreInColumn: number; centreInHero: number };
  /** The avatar's box (the live avatar's stage), in the crop: its size, its top and its centre's offset. */
  stage: { width: number; height: number; top: number; centre: number };
  /** The picture, in the avatar's box. */
  picture: { left: number; top: number; width: number; height: number };
  pointer: string;
  /** Whether a press on the crop's middle lands on the avatar's box. */
  hitsStage: boolean;
};

const MEASURE_STAGE = `(() => {
  const stage = document.querySelector('[data-testid="names-hero-stage"]');
  const crop = stage.parentElement;
  const hero = stage.closest('[data-testid="names-hero"]');
  const r = (e) => e.getBoundingClientRect();
  const s = r(stage), c = r(crop), p = r(stage.querySelector("img")), col = r(crop.parentElement), h = r(hero);
  const cs = getComputedStyle(hero);
  const padL = parseFloat(cs.paddingLeft) + parseFloat(cs.borderLeftWidth), padR = parseFloat(cs.paddingRight) + parseFloat(cs.borderRightWidth);
  const hit = document.elementFromPoint(c.left + c.width / 2, c.top + c.height / 2);
  const mid = (b) => b.left + b.width / 2;
  return {
    heroInner: h.width - padL - padR,
    column: col.width,
    crop: { width: c.width, height: c.height, centreInColumn: mid(c) - mid(col), centreInHero: mid(c) - (h.left + padL + (h.width - padL - padR) / 2) },
    stage: { width: s.width, height: s.height, top: s.top - c.top, centre: mid(s) - mid(c) },
    picture: { left: p.left - s.left, top: p.top - s.top, width: p.width, height: p.height },
    pointer: getComputedStyle(stage).pointerEvents,
    hitsStage: !!hit && stage.contains(hit),
  };
})()`;

describe.each([
  // [viewport, width, height, the crop's width ("fill": the hero's whole width) and height, and the avatar box's
  // width, height and top in the crop]. The phone's crop is Figma's avatar-crop (4697:103682): 315 x 218, centred,
  // narrower only where the phone is.
  ["large desktop", 1920, 1080, 427.138, 383, 473, 946, -100],
  ["desktop", 1280, 800, 260, 233, 288, 576, -61],
  ["phone", 390, 844, 315, 218, 349, 698, -74],
  ["narrowest phone", 320, 640, "fill", 218, 349, 698, -74],
] as const)("the avatar at %s (%i px)", (_, width, height, cropWidth, cropHeight, stageWidth, stageHeight, stageTop) => {
  it("stands in the snapshot's box, which the live avatar fills, and lets presses through", async () => {
    await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await page.load();
    await until(`document.querySelector('[data-state="idle"] img[src*="default-avatar-body"]')?.complete`);
    const m = await evaluate<Stage>(MEASURE_STAGE);
    expect(m.crop.width).toBeCloseTo(cropWidth === "fill" ? m.heroInner : cropWidth, 1);
    if (cropWidth === "fill") expect(m.heroInner).toBeLessThan(315);
    expect(m.crop.height).toBe(cropHeight);
    expect(m.crop.centreInColumn).toBeCloseTo(0, 1);
    if (width <= 1023) expect(m.crop.centreInHero).toBeCloseTo(0, 1);
    expect(m.stage).toEqual({ width: stageWidth, height: stageHeight, top: stageTop, centre: 0 });
    // The picture fills the box: the default avatar is 1:2, as the profile snapshots are.
    expect(m.picture).toEqual({ left: 0, top: 0, width: stageWidth, height: stageHeight });
    expect(m.pointer).toBe("none");
    expect(m.hitsStage).toBe(false);
  }, 60_000);
});
