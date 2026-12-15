// @vitest-environment node
// The checkout dialogs' shell in a real browser (checkoutDialog.browser.tsx): `Modal`'s native modal dialog keeps Tab
// inside and the page inert, and the shell puts a focus lost by its own screens back on the dialog before the next key,
// but never takes it from a dialog opened above it, whichever comes first in the page. jsdom has no top layer and no
// inert page, so these run in Chrome or Chromium.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/checkout/components/checkoutDialog.browser.tsx", {
  // library/ has no node_modules: viem and zod resolve to Sites' copies. The kit's module reaches @dcl/schemas, which
  // ships CommonJS.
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

/** Loads the fixture with `extra` (such as `busy=1`), as a new document, and opens the checkout from Buy now. */
async function open(extra = "") {
  const state = `${extra}&load=${++loads}`;
  await page.evaluate(`(sessionStorage.setItem("fixture", ${JSON.stringify(state)}), true)`);
  await page.load();
  await page.until(`document.documentElement.dataset.fixture === ${JSON.stringify(state)}`);
  await page.press(await page.center("[data-testid=buy-now]"));
  await page.until("document.querySelector('[data-testid=checkout]')?.open === true");
}

/** The focused element: its test id, or its tag and accessible label. */
const focused = () =>
  page.evaluate<string>(
    "(() => { const a = document.activeElement; return a ? (a.dataset.testid ?? [a.tagName.toLowerCase(), a.getAttribute('aria-label') ?? ''].join(' ').trim()) : 'none' })()",
  );
const closes = () => page.evaluate<string | null>("document.documentElement.dataset.closed ?? null");
const isOpen = () => page.evaluate<boolean>("document.querySelector('[data-testid=checkout]')?.open === true");

async function key(name: "Tab" | "Escape", shift = false) {
  const codes = { Tab: 9, Escape: 27 };
  const event = { key: name, code: name, windowsVirtualKeyCode: codes[name], modifiers: shift ? 8 : 0 };
  await page.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...event });
  await page.send("Input.dispatchKeyEvent", { type: "keyUp", ...event });
}

describe("the checkout dialog's name and first focus", () => {
  it("takes the focus as it opens, and is named by its title and what is bought, the title drawn once", async () => {
    await open();
    expect(await focused()).toBe("checkout");
    const name = await page.evaluate<{ labelled: string; title: string; drawn: number }>(`(() => {
      const dialog = document.querySelector("[data-testid=checkout]");
      const title = document.getElementById(dialog.getAttribute("aria-labelledby"));
      const drawn = [...dialog.querySelectorAll("*")].filter((el) => [...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.includes("Buy Item")) && el.getClientRects().length > 0 && getComputedStyle(el).clipPath === "none").length;
      return { labelled: title.textContent, title: title.tagName, drawn };
    })()`);
    expect(name).toEqual({ labelled: "Buy Item — Nacho Hat", title: "H2", drawn: 1 });
  }, 30_000);
});

describe("the checkout dialog's focus", () => {
  it("hands the focus of a pack its own press disables back to the dialog, and Tab goes on inside the dialog", async () => {
    await open();
    await page.press(await page.center("[data-testid=pack]"));
    await page.until("document.querySelector('[data-testid=pack]').disabled");
    // Repaired before any key, though only the pack's own component drew again.
    expect(await focused()).toBe("checkout");
    await key("Tab");
    expect(await focused()).toBe("button Close");
    await key("Tab", true);
    expect(await focused()).toBe("cancel");
  }, 30_000);

  it("hands the focus of a network switch its own press removes back to the dialog", async () => {
    await open();
    await page.press(await page.center("[data-testid=switch]"));
    await page.until("document.querySelector('[data-testid=switch]') === null");
    expect(await focused()).toBe("checkout");
    await key("Tab");
    expect(await focused()).toBe("button Close");
  }, 30_000);

  it("keeps Tab and Shift+Tab on its own controls, never the page's", async () => {
    await open();
    const seen = new Set<string>();
    for (let n = 0; n < 6; n++) {
      await key("Tab");
      seen.add(await focused());
    }
    for (let n = 0; n < 6; n++) {
      await key("Tab", true);
      seen.add(await focused());
    }
    expect([...seen].sort()).toEqual(["button Close", "cancel", "pack", "switch"]);
  }, 30_000);

  it("keeps Tab and Shift+Tab on the dialog while a purchase runs and it has no control at all", async () => {
    await open("busy=1");
    expect(await page.evaluate<number>("document.querySelector('[data-testid=checkout]').querySelectorAll('button').length")).toBe(0);
    await key("Tab");
    expect(await focused()).toBe("checkout");
    await key("Tab", true);
    expect(await focused()).toBe("checkout");
  }, 30_000);

  it.each(["above", "before"])("leaves a focus lost in a wallet's dialog opened over it (drawn %s it) to that dialog", async (where) => {
    await open(`wallet=${where}`);
    await page.press(await page.center("[data-testid=open-wallet]"));
    await page.until("document.querySelector('[data-testid=wallet]')?.open === true");
    await page.press(await page.center("[data-testid=approve]"));
    // The wallet's Approve went and the checkout's network switch with it, in the same render.
    await page.until("document.querySelector('[data-testid=approve]') === null && document.querySelector('[data-testid=switch]') === null");
    expect(await page.evaluate<boolean>("document.querySelector('[data-testid=checkout]').contains(document.activeElement)")).toBe(false);
    expect(await focused()).not.toBe("checkout");
  }, 30_000);
});

describe("the checkout dialog's closing", () => {
  it("closes on Escape and gives the focus back to Buy now", async () => {
    await open();
    await key("Escape");
    await page.until("document.documentElement.dataset.closed === '1'");
    expect(await isOpen()).toBe(false);
    expect(await focused()).toBe("buy-now");
  }, 30_000);

  // Last in the file: the press is a user gesture, so the purchase's leave hold makes the browser ask before the next load.
  it("neither closes nor asks to on Escape or the backdrop while a purchase runs, and shows no close button", async () => {
    await open("busy=1");
    await key("Escape");
    await page.press({ x: 4, y: 4 });
    expect(await closes()).toBe(null);
    expect(await isOpen()).toBe(true);
    expect(await page.evaluate<number>("document.querySelectorAll('[data-testid=checkout] button[aria-label=Close]').length")).toBe(0);
  }, 30_000);
});
