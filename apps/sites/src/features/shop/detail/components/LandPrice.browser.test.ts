// @vitest-environment node
// The LAND page's price in Chromium: a reader hears the amount with its network's MANA once, while the page still draws
// "1,500 MANA". The drawn unit is CSS content (landpdp.css), which Chromium reads unless its alternative text is empty;
// jsdom applies no stylesheet, so only a real browser shows it.
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { browserPage } from "../../../test-utils/browser/harness";

const page = browserPage("/src/features/shop/detail/components/landPrice.browser.tsx", {
  // library/ has no node_modules: viem and zod resolve to Sites' copies.
  aliases: true,
  dedupe: ["viem", "zod"],
  prebundle: ["react/jsx-runtime", "react-router", "@tanstack/react-query", "viem", "zod"],
});
beforeAll(async () => {
  await page.open();
  await page.load();
}, 120_000);
afterAll(page.close);

let loads = 0;
async function visit(price: "listed" | "rent") {
  const state = `price=${price}&load=${++loads}`;
  // A new document for each state, loaded by the harness (which waits for it to commit), never a reload from inside the
  // old one: a poll still running there when it unloads loses its page.
  await page.evaluate(`(sessionStorage.setItem("fixture", ${JSON.stringify(state)}), true)`);
  await page.load();
  await page.until(`document.documentElement.dataset.fixture === ${JSON.stringify(state)}`);
  await page.until("!!document.querySelector('.shop-landtoken__price-value .shop-landtoken__price-mana')");
}

/** The words Chromium's accessibility tree holds under an element, in reading order (generated content included). */
async function heard(selector: string): Promise<string> {
  const { result } = (await page.send("Runtime.evaluate", { expression: `document.querySelector(${JSON.stringify(selector)})` })) as { result: { objectId: string } };
  const { nodes } = (await page.send("Accessibility.queryAXTree", { objectId: result.objectId, role: "StaticText" })) as { nodes: { name?: { value: string } }[] };
  return nodes.map((node) => node.name?.value ?? "").join(" ").replace(/\s+/g, " ").trim();
}

/** The drawn unit and the price's box, as laid out. */
const drawn = () =>
  page.evaluate<{ unit: string; width: number; height: number }>(`(() => {
    const value = document.querySelector('.shop-landtoken__price-value');
    const box = value.getBoundingClientRect();
    return { unit: getComputedStyle(value.querySelector('.shop-landtoken__price-mana'), '::after').content, width: box.width, height: box.height };
  })()`);

describe("when the LAND page draws its price", () => {
  it("should read a listing's price once with its network's MANA, still drawing the unit", async () => {
    await visit("listed");
    expect(await heard("[data-testid=land-price]")).toBe("1,500 MANA on Sepolia");
    const { unit, width } = await drawn();
    expect(unit).toMatch(/^" MANA"/);
    // The same box as the unit read aloud: silencing it moved nothing.
    await page.evaluate(`(() => { const style = document.createElement('style'); style.id = 'read-unit'; style.textContent = '.shop-landpdp .shop-landtoken__price-mana::after { content: " MANA"; }'; document.head.append(style); return true })()`);
    expect(await heard("[data-testid=land-price]")).toBe("1,500 MANA MANA on Sepolia");
    expect((await drawn()).width).toBe(width);
  });

  it("should read the rental price per day once with its network's MANA", async () => {
    await visit("rent");
    expect(await heard(".shop-landtoken__price-value")).toBe("1 MANA on Sepolia /day");
    expect((await drawn()).unit).toMatch(/^" MANA"/);
  });
});
