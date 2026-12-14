// @vitest-environment node
import { afterAll, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { browserPage } from "@/features/test-utils/browser/harness";

const page = browserPage("/src/routes/event-editor-actions.browser.tsx", {
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "@xstate/react", "xstate", "viem", "zod"],
});
let fixtureNumber = 0;

async function loadEditor() {
  const previousDocument = await page.evaluate<number>("performance.timeOrigin");
  await page.send("Page.bringToFront");
  // Vite can replace the initial document during dependency optimization. Wait for the
  // editor in the replacement document even if the first navigation's load event is lost.
  const navigation = page.load()
    .catch((error: unknown) => {
      if (!(error instanceof Error) || error.message !== "Timed out waiting for the page to finish loading") throw error;
    });
  const editor = (async () => {
    const deadline = Date.now() + 90_000;
    while (Date.now() < deadline) {
      try {
        const url = await page.evaluate<string>(`performance.timeOrigin !== ${previousDocument} &&
          document.querySelector("[data-editor] input[type=email]") &&
          document.scrollingElement.className.includes("nativeWeb") ? location.href : ""`);
        if (url) return url;
      } catch (error) {
        if (!(error instanceof Error) || !/context|navigation/i.test(error.message)) throw error;
      }
      await new Promise(resolve => setTimeout(resolve, 200));
    }
    throw new Error("The event editor did not mount in the fixture");
  })();
  await Promise.race([editor, navigation.then(() => editor)]);
}

beforeAll(async () => {
  await page.open();
  await loadEditor();
}, 120_000);
afterAll(async () => {
  try {
    await page.send("Emulation.clearDeviceMetricsOverride");
    await page.send("Emulation.setTouchEmulationEnabled", { enabled: false });
  } finally {
    await page.close();
  }
}, 45_000);

async function prepareEditor(width: number, height: number, editing = false) {
  const mobile = width < 600;
  await page.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile });
  await page.send("Emulation.setTouchEmulationEnabled", { enabled: mobile });
  const fixture = `${editing ? "edit" : "create"}-${++fixtureNumber}`;
  await page.evaluate(`location.hash = ${JSON.stringify(fixture)}`);
  await page.until(`[...document.querySelectorAll("[data-editor] input")].some(input => input.value === ${JSON.stringify(`Open studio ${fixture}`)})`);
  // A document can still be moving from a touch gesture after the fixture remounts.
  await page.evaluate(`new Promise((resolve, reject) => {
    let previous = scrollY, stableSince = performance.now();
    const deadline = stableSince + 5000;
    function sample(now) {
      if (scrollY !== previous) {
        previous = scrollY;
        stableSince = now;
      }
      if (now - stableSince >= 200) resolve();
      else if (now >= deadline) reject(new Error("The document was still scrolling before test input"));
      else requestAnimationFrame(sample);
    }
    requestAnimationFrame(sample);
  })`);
}

async function pressKey(key: string, windowsVirtualKeyCode: number) {
  const text = key === "Enter" ? "\r" : undefined;
  await page.send("Input.dispatchKeyEvent", { type: "keyDown", key, code: key, windowsVirtualKeyCode, text });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, windowsVirtualKeyCode });
}

describe.each([{ width: 1440, height: 900 }, { width: 390, height: 844 }])("the event editor at $width px", ({ width, height }) => {
  beforeEach(() => prepareEditor(width, height), 45_000);

  it("scrolls the document from either column using the native web scrollbar", async () => {
    const mobile = width < 600;
    for (const column of ["coverPanel", "schedulePanel"]) {
      const selector = `[data-editor] [class*="${column}"]`;
      const point = await page.evaluate<{ x: number; y: number; offset: number }>(`(async () => {
        const panel = document.querySelector(${JSON.stringify(selector)});
        scrollTo(0, Math.max(0, panel.getBoundingClientRect().top + scrollY - 80));
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const rect = panel.getBoundingClientRect();
        const x = rect.x + rect.width * 0.4, y = Math.max(160, rect.y + 150);
        if (!panel.contains(document.elementFromPoint(x, y))) throw Error("Gesture origin outside column");
        return { x, y, offset: scrollY };
      })()`);
      if (mobile) {
        await page.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: point.x, y: point.y }] });
        for (const distance of [25, 50, 75, 100]) {
          await page.send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: point.x, y: point.y - distance }] });
        }
        await page.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      } else {
        await page.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY: 100 });
      }
      await page.until(`document.scrollingElement.scrollTop > ${point.offset}`);
      expect(await page.evaluate(`document.querySelector(${JSON.stringify(selector)}).scrollTop`)).toBe(0);
    }
    expect(await page.evaluate('getComputedStyle(document.scrollingElement, "::-webkit-scrollbar").width')).toBe("6px");
  }, 30_000);

  it.each([
    { fraction: 0, action: "Preview", destination: "dialog[open]" },
    { fraction: 0.5, action: "Cancel", destination: "main[aria-label=Events]" },
    { fraction: 1, action: "Submit Event", destination: "[data-state=submitted]" },
  ])("keeps every action reachable and accepts $action at scroll fraction $fraction", async ({ fraction, action, destination }) => {
    const mobile = width < 600;
    const result = await page.evaluate<{ overflow: number; scrollTop: number; reachable: string[]; point: { x: number; y: number } }>(`(async () => {
      const scroller = document.scrollingElement;
      const fields = document.querySelector("[data-editor] input[type=email]");
      let ancestor = fields.parentElement;
      while (ancestor && ancestor !== scroller) {
        if (ancestor.scrollHeight > ancestor.clientHeight && /auto|scroll/.test(getComputedStyle(ancestor).overflowY)) throw Error("Fields scroll independently of the document");
        ancestor = ancestor.parentElement;
      }
      const overflow = scroller.scrollHeight - scroller.clientHeight;
      scroller.scrollTop = overflow * ${fraction};
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const names = ["Preview", "Cancel", "Submit Event"];
      const actions = [...document.querySelectorAll("[data-editor] button, [data-editor] a")].filter(el => names.includes(el.textContent.trim()));
      const reachable = actions.filter(el => {
        const r = el.getBoundingClientRect();
        return !el.disabled && r.top >= 0 && r.bottom <= innerHeight && el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      }).map(el => el.textContent.trim());
      const chosen = actions.find(el => el.textContent.trim() === ${JSON.stringify(action)}).getBoundingClientRect();
      return { overflow, scrollTop: scroller.scrollTop, reachable, point: { x: chosen.x + chosen.width / 2, y: chosen.y + chosen.height / 2 } };
    })()`);
    expect(result.overflow).toBeGreaterThan(0);
    expect(Math.abs(result.scrollTop - result.overflow * fraction)).toBeLessThanOrEqual(1);
    expect(result.reachable).toEqual(["Preview", "Cancel", "Submit Event"]);
    if (fraction === 1) {
      const clearance = await page.evaluate<number>(`(() => {
        const fields = [...document.querySelectorAll("[data-editor] input")];
        const last = fields.filter(el => el.getBoundingClientRect().height > 0).at(-1);
        const actions = document.querySelector('[data-editor] [class*="editorActions"]');
        return actions.getBoundingClientRect().top - last.getBoundingClientRect().bottom;
      })()`);
      expect(clearance).toBeGreaterThanOrEqual(0);
    }
    if (action === "Preview") {
      await page.evaluate(`document.elementFromPoint(${result.point.x}, ${result.point.y}).closest("button").focus()`);
      await pressKey("Enter", 13);
    } else if (mobile) {
      await page.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [result.point] });
      await page.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    } else {
      await page.press(result.point);
    }
    await page.until(`document.querySelector(${JSON.stringify(destination)})`);
    if (action === "Preview") {
      await pressKey("Escape", 27);
      await page.until('!document.querySelector("dialog[open]") && document.activeElement?.textContent.trim() === "Preview"');
      const submitReachable = await page.evaluate<boolean>(`(() => {
        const submit = [...document.querySelectorAll('[class*="editorActions"] button')].find(button => button.textContent.trim() === "Submit Event");
        const r = submit.getBoundingClientRect();
        return !submit.disabled && submit.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
      })()`);
      expect(submitReachable).toBe(true);
    }
  }, 30_000);

  it("keeps the next field visible during Tab navigation past sticky actions", async () => {
    const covered = await page.evaluate<boolean>(`(async () => {
      const editor = document.querySelector("[data-editor]");
      const email = editor.querySelector("input[type=email]");
      const search = editor.querySelector('input[placeholder="Search the catalogue or paste an asset URN"]');
      const bar = editor.querySelector('[class*="editorActions"]');
      scrollTo(0, 0);
      email.focus({ preventScroll: true });
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      scrollTo(0, search.getBoundingClientRect().bottom + scrollY - bar.getBoundingClientRect().top - search.offsetHeight / 2);
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return search.getBoundingClientRect().bottom > bar.getBoundingClientRect().top;
    })()`);
    if (width < 600) expect(covered).toBe(true);

    await pressKey("Tab", 9);

    await page.until(`document.activeElement === document.querySelector('[data-editor] input[placeholder="Search the catalogue or paste an asset URN"]')`);
    const clear = await page.evaluate<boolean>(`document.activeElement.getBoundingClientRect().bottom <= document.querySelector('[class*="editorActions"]').getBoundingClientRect().top`);
    expect(clear).toBe(true);
  }, 30_000);
});

describe("the desktop event editor action bar", () => {
  beforeEach(() => prepareEditor(1440, 900), 45_000);

  it("should continue the page gradient behind the sticky actions", async () => {
    const backgrounds = await page.evaluate<{ page: string[]; actions: string[] }>(`(() => {
      const editor = document.querySelector("[data-editor]");
      const bar = editor.querySelector('[class*="editorActions"]');
      const pageStyle = getComputedStyle(editor);
      const barStyle = getComputedStyle(bar);
      return {
        page: [pageStyle.backgroundImage, pageStyle.backgroundAttachment],
        actions: [barStyle.backgroundImage, barStyle.backgroundAttachment],
      };
    })()`);
    expect(backgrounds.page[0]).toContain("radial-gradient");
    expect(backgrounds.actions).toEqual(backgrounds.page);
  });
});

describe("the mobile event editor action bar", () => {
  beforeEach(() => prepareEditor(390, 844), 45_000);

  it("should retain the solid mobile backing", async () => {
    const backing = await page.evaluate<{ image: string; color: string; solidColor: string }>(`(() => {
      const bar = document.querySelector('[data-editor] [class*="editorActions"]');
      const style = getComputedStyle(bar);
      const solid = document.createElement("span").style;
      solid.backgroundColor = style.getPropertyValue("--dcl-profile-gradient-end");
      return { image: style.backgroundImage, color: style.backgroundColor, solidColor: solid.backgroundColor };
    })()`);
    expect(backing.image).toEqual("none");
    expect(backing.color).toEqual(backing.solidColor);
  });
});

describe("the mobile edit event form", () => {
  it("keeps Preview, Delete, Cancel and Save changes available and clears the last field", async () => {
    await prepareEditor(390, 844, true);
    await page.until('[...document.querySelectorAll("button")].some(button => button.textContent.trim() === "Save changes")');

    for (const edge of ["start", "end"]) {
      const result = await page.evaluate<{ actions: string[]; clearance: number }>(`(async () => {
        const scroller = document.scrollingElement;
        scroller.scrollTop = ${edge === "start"} ? 0 : scroller.scrollHeight - scroller.clientHeight;
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const bar = document.querySelector('[class*="editorActions"]');
        const search = document.querySelector('input[placeholder="Search the catalogue or paste an asset URN"]');
        const actions = [...bar.querySelectorAll("button, a")].filter(el => {
          const r = el.getBoundingClientRect();
          return !el.disabled && r.top >= 0 && r.bottom <= innerHeight && el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
        }).map(el => el.textContent.trim());
        return { actions, clearance: bar.getBoundingClientRect().top - search.getBoundingClientRect().bottom };
      })()`);
      expect(result.actions).toEqual(["Preview", "Delete", "Cancel", "Save changes"]);
      if (edge === "end") expect(result.clearance).toBeGreaterThanOrEqual(0);
    }
  }, 30_000);
});
