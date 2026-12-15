// @vitest-environment jsdom
import "@/features/shop/test-setup";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { textWithoutHidden } from "@/features/test-utils/visible-text";
import { KIT, kitNode } from "./kit";

// The runner's `shows` match substrings, so "12 MANA" alone would also pass "112 MANA" or an amount in wei, "750
// Credits" would pass "2,750 Credits", and "My MANA Balance: 12.5" would pass "12.55" or "12.5K". Each price and balance
// is read whole here: its DOM text without the aria-hidden subtrees (`textWithoutHidden`, whitespace collapsed), and a
// Credits amount's visible figure, which is aria-hidden, on its own.

/** A Credits amount's visible figure: the aria-hidden number beside its coin, which is aria-hidden too. */
const figure = (amount: HTMLElement) => amount.querySelector('span[aria-hidden="true"]')?.textContent ?? null;

describe("the checkout kit's capture views", () => {
  it.each(KIT.map((view) => view.id))("should draw %s in the kit's dialog with no host providers", (id) => {
    render(kitNode(id));
    screen.getByRole("dialog");
  });

  it.each([
    ["shop/kit/asset-credits", "1,250 Credits", "1,250"],
    ["shop/kit/asset-quantity", "750 Credits", "750"],
    ["shop/kit/asset-mana-ethereum", "12 MANA", null],
    ["shop/kit/asset-mana-polygon", "12.34 MANA", null],
  ])("should draw exactly the price of %s, amount and unit", (id, price, visible) => {
    render(kitNode(id));
    const amount = screen.getByTestId("kit-price");
    expect(textWithoutHidden(amount)).toBe(price);
    if (visible !== null) expect(figure(amount)).toBe(visible);
  });

  it.each([
    ["shop/kit/head-credits", "My Credits Balance:1,250 Credits", "1,250", null],
    ["shop/kit/head-zero", "My Credits Balance:0 Credits", "0", null],
    ["shop/kit/head-unavailable", "My Credits Balance:—", null, null],
    ["shop/kit/head-mana-ethereum", "My MANA Balance:12.5", null, "ethereum"],
    ["shop/kit/head-mana-polygon", "My MANA Balance:12.5", null, "polygon"],
    ["shop/kit/head-mana-unavailable", "My MANA Balance:—", null, "ethereum"],
  ])("should draw exactly the balance of %s, label and value, with its network's mark", (id, balance, visible, network) => {
    render(kitNode(id));
    const head = screen.getByTestId("kit-balance");
    expect(textWithoutHidden(head)).toBe(balance);
    expect(figure(head)).toBe(visible);
    expect([...head.querySelectorAll("[data-network]")].map((mark) => mark.getAttribute("data-network"))).toEqual(network ? [network] : []);
  });
});
