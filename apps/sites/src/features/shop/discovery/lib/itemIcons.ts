// from: shop@94584a5c:app/src/lib/itemIcons.ts
import type { IconName } from "@shop/discovery/lib/iconName";
import type { CatalogItem } from "@shop/discovery/lib/catalogItem";

const CATEGORY_ICON: Record<string, IconName> = {
  head: "cat-head",
  hat: "cat-head",
  hair: "cat-head",
  facial_hair: "cat-head",
  eyes: "cat-head",
  eyebrows: "cat-head",
  mouth: "cat-head",
  mask: "cat-head",
  helmet: "cat-head",
  tiara: "cat-head",
  top_head: "cat-head",
  upper_body: "cat-upper",
  hands_wear: "cat-handwear",
  lower_body: "cat-lower",
  feet: "cat-feet",
  earring: "cat-accessories",
  eyewear: "cat-accessories",
  skin: "cat-skins",
  dance: "emote-dance",
  stunt: "emote-stunt",
  greetings: "emote-greetings",
  fun: "emote-fun",
  poses: "emote-poses",
  reactions: "emote-reactions",
  horror: "emote-horror",
};

/** The card's category chip icon, or null when the category has none. */
export function categoryIcon(item: Pick<CatalogItem, "category" | "wearableCategory">): IconName | null {
  const key = item.wearableCategory?.toLowerCase();
  // Own keys only: a creator's slot name like "constructor" must not reach Object.prototype.
  if (key && Object.hasOwn(CATEGORY_ICON, key)) return CATEGORY_ICON[key]!;
  if (item.category === "emote") return "emote-misc";
  return null;
}

// Figma's item-category-tag draws each slot's own backpack icon; the cards' chip groups slots under one.
const SLOT_ICON: Record<string, IconName> = {
  head: "cat-head",
  hat: "cat-hat",
  hair: "cat-hair",
  facial_hair: "cat-facial-hair",
  eyes: "cat-eyes",
  eyebrows: "cat-eyebrows",
  mouth: "cat-mouth",
  mask: "cat-mask",
  helmet: "cat-helmet",
  tiara: "cat-tiara",
  top_head: "cat-top-head",
  upper_body: "cat-upper",
  hands_wear: "cat-handwear",
  // Not a wearable slot but a body part an entity can name in its hides (Hides): drawn as handwear.
  hands: "cat-handwear",
  lower_body: "cat-lower",
  feet: "cat-feet",
  earring: "cat-earring",
  eyewear: "cat-eyewear",
  skin: "cat-skins",
};

/** The product page's category tag icon: the slot's own icon, else the card's. */
export function slotIcon(item: Pick<CatalogItem, "category" | "wearableCategory">): IconName | null {
  const key = item.wearableCategory?.toLowerCase();
  if (item.category !== "emote" && key && Object.hasOwn(SLOT_ICON, key)) return SLOT_ICON[key]!;
  return categoryIcon(item);
}

export function genderIcon(gender: CatalogItem["gender"]): IconName | null {
  if (gender === "male") return "gender-male";
  if (gender === "female") return "gender-female";
  if (gender === "unisex") return "gender-unisex";
  return null;
}
