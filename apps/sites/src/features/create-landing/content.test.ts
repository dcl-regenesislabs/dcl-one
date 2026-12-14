import { expect, it } from "vitest";

import { copy, createCards, faqItems } from "./content";

const links = createCards.flatMap((card) => card.tabs.flatMap((tab) => tab.links));

it("links the Shop through its items page and category filter", () => {
  expect(links.filter((link) => link.url.startsWith("/shop/browse"))).toEqual([]);
  expect(links.filter((link) => link.url.startsWith("/shop/"))).toEqual([
    { label: "Wearables in the Shop", url: "/shop/items?category=wearable" },
    { label: "Smart Wearables in the Shop", url: "/shop/items?category=wearable&smart=true" },
    { label: "Emotes in the Shop", url: "/shop/items?category=emote" },
  ]);
});

it("keeps the FAQ copy decentraland.org shows", () => {
  const answers = faqItems.map((faq) => faq.answer).join("\n");
  expect(answers).toContain("They exist separately");
  for (const typo of ["The exist", "Learn more here.", "first time-creating", "Open  Calls"]) {
    expect(answers).not.toContain(typo);
  }
  expect(copy.faqs.cta).toBe("See all FAQs");
});
