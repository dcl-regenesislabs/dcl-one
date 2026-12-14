import type { PBAvatarShape } from '@dcl/ecs';

import type {
  WearableCategory,
  WearableCategoryGroup,
  WearableCategoryInfo,
} from '../../../lib/logic/wearables';
import {
  FACE_SLOTS,
  WEARABLE_CATEGORIES,
  WEARABLE_CATEGORY_GROUPS,
  getBaseOutfit,
  getBaseOutfitSlot,
  getCategoryLabel,
  getSceneWearableCategory,
  getSceneWearableName,
  isWearableUrn,
} from '../../../lib/logic/wearables';
import { toHex } from '../../ui/ColorField/utils';
import type { WearableItem } from './catalog';

export type Color3 = NonNullable<PBAvatarShape['skinColor']>;

/** The colours an NPC gets when AvatarShape leaves one unset (`avatar_shape.proto`). */
export const DEFAULT_SKIN_COLOR: Color3 = { r: 0.6, g: 0.462, b: 0.356 };
export const DEFAULT_HAIR_COLOR: Color3 = { r: 0.283, g: 0.142, b: 0 };
export const DEFAULT_EYE_COLOR: Color3 = { r: 0.6, g: 0.462, b: 0.356 };

/**
 * What the avatar preview shows: the worn URNs, and the face an explorer adds to a slot the list
 * leaves empty. Scene files cannot go in the hosted preview.
 */
export function getPreviewUrns(rows: readonly WearableRow[], bodyShape: string): string[] {
  const worn = rows.filter($ => !$.replacedBy && isWearableUrn($.value));
  const filled = new Set(rows.filter($ => !$.replacedBy).map($ => $.category));
  const outfit = getBaseOutfit(bodyShape);
  const face = FACE_SLOTS.filter(slot => !filled.has(slot)).map(slot => outfit[slot]!);
  return [...worn.map($ => $.value), ...face];
}

export type WearableRow = {
  /** The item as it is in `AvatarShape.wearables`. */
  value: string;
  index: number;
  name: string;
  category?: WearableCategory;
  categoryLabel: string;
  source?: WearableItem['source'];
  thumbnail?: string;
  /** Name of a later item of the same category, which the avatar wears instead. */
  replacedBy?: string;
  /** Neither a URN nor a scene `.glb`; explorers skip it. */
  invalid: boolean;
};

/**
 * One row per item of `wearables`, in order. `resolved` holds what the catalogs know about the
 * URNs. Of two items with the same category the later one is worn, so the earlier one is marked.
 */
export function toWearableRows(
  wearables: readonly string[],
  resolved: ReadonlyMap<string, WearableItem>,
): WearableRow[] {
  const rows = wearables.map((value, index): WearableRow => {
    if (isWearableUrn(value)) {
      const item = resolved.get(value);
      const baseSlot = item ? undefined : getBaseOutfitSlot(value);
      return {
        value,
        index,
        name: item?.name ?? value.split(':').pop() ?? value,
        category: item?.category ?? baseSlot,
        categoryLabel: item
          ? getCategoryLabel(item.category)
          : baseSlot
            ? getCategoryLabel(baseSlot)
            : 'Wearable',
        source: item?.source ?? (baseSlot ? 'base' : undefined),
        thumbnail: item?.thumbnail,
        invalid: false,
      };
    }
    const category = getSceneWearableCategory(value);
    return {
      value,
      index,
      name: category ? getSceneWearableName(value) : value,
      category,
      categoryLabel: category
        ? getCategoryLabel(category)
        : 'Not a wearable: use a URN or a name_category.glb file',
      source: category ? 'scene' : undefined,
      invalid: !category,
    };
  });

  const wornByCategory = getWornBySlot(rows);
  return rows.map(row => {
    const worn = row.category ? wornByCategory.get(row.category) : undefined;
    return worn && worn !== row ? { ...row, replacedBy: worn.name } : row;
  });
}

/** The wearable each slot shows, after later items replace earlier ones. */
export function getWornBySlot(rows: readonly WearableRow[]): Map<WearableCategory, WearableRow> {
  const worn = new Map<WearableCategory, WearableRow>();
  for (const row of rows) {
    if (row.category) worn.set(row.category, row);
  }
  return worn;
}

/**
 * Puts `item` on the avatar: it takes the place of whatever the list had in its slot, so the list
 * keeps one item per slot instead of growing with items the avatar no longer wears. An item whose
 * slot isn't known yet (a URN no catalog answered for) replaces nothing.
 */
export function addWearable(
  wearables: readonly string[],
  item: { id: string; category?: WearableCategory },
  categoryOf: (value: string) => WearableCategory | undefined,
): string[] {
  const kept = wearables.filter(
    $ => $ !== item.id && (!item.category || categoryOf($) !== item.category),
  );
  return [...kept, item.id];
}

/** Takes the items of `category` off the avatar. */
export function removeCategory(
  wearables: readonly string[],
  category: WearableCategory,
  categoryOf: (value: string) => WearableCategory | undefined,
): string[] {
  return wearables.filter($ => categoryOf($) !== category);
}

export type WearItem = { id: string; category?: WearableCategory; needsSlotName?: boolean };

/**
 * Puts `item` on the avatar. A rigged model whose name gives no slot is copied first to the name
 * the slot gives it (explorers read the slot from the file name), and the copy is worn: the
 * original file, and any scene code that loads it, stay as they were. The list is read again after
 * the copy, so an edit made meanwhile is kept.
 */
export async function wearItem(
  item: WearItem,
  {
    copyToSlotName,
    read,
    write,
    categoryOf,
  }: {
    copyToSlotName: (path: string, category: WearableCategory) => Promise<string | undefined>;
    read: () => readonly string[];
    write: (wearables: string[]) => void;
    categoryOf: (value: string) => WearableCategory | undefined;
  },
): Promise<string | undefined> {
  let id = item.id;
  if (item.needsSlotName && item.category) {
    const copy = await copyToSlotName(id, item.category);
    if (!copy) return undefined;
    id = copy;
  }
  write(addWearable(read(), { id, category: item.category }, categoryOf));
  return id;
}

/** `models/jetpack_suit.glb` → `jetpack_suit`. */
export function getFileStem(path: string): string {
  return (path.split('/').pop() ?? path).replace(/\.glb$/i, '');
}

/** `models/jetpack_suit.glb` → `jetpack_suit_upper_body.glb`: the name a slot gives a scene file. */
export function getSlotFileName(path: string, category: WearableCategory): string {
  return `${getFileStem(path)}_${category}.glb`;
}

/** The slots that take a hair or eye colour, and which one; the face rows show a swatch for it. */
export const SLOT_COLORS: Partial<Record<WearableCategory, 'hairColor' | 'eyeColor'>> = {
  hair: 'hairColor',
  eyebrows: 'hairColor',
  facial_hair: 'hairColor',
  eyes: 'eyeColor',
};

/** The rows that show a swatch: one per colour, on the slot it is named after. */
export const SWATCH_SLOTS: readonly WearableCategory[] = ['hair', 'eyes'];

/** Eyes, eyebrows and mouth: an explorer fills them when the list leaves them out. */
export function isMandatorySlot(category: WearableCategory): boolean {
  return FACE_SLOTS.includes(category);
}

const BASE_WEARABLES = 'urn:decentraland:off-chain:base-avatars:';
const BASE_EMOTES = [
  'urn:decentraland:off-chain:base-emotes:',
  'urn:decentraland:off-chain:base-scene-emotes:',
];

/** A wearable given by URN that isn't a base one: another creator may have published it. */
export function isOtherCreatorsWearable(value: string): boolean {
  return isWearableUrn(value) && !value.toLowerCase().startsWith(BASE_WEARABLES);
}

/** An emote given by URN that isn't from the base collections (a built-in name is no URN). */
export function isOtherCreatorsEmote(value: string | undefined): boolean {
  if (!value || !isWearableUrn(value)) return false;
  const urn = value.toLowerCase();
  return !BASE_EMOTES.some($ => urn.startsWith($));
}

export type SlotRow = {
  category: WearableCategory;
  label: string;
  /** What the avatar wears in the slot, when the list has it. */
  worn?: WearableRow;
  mandatory: boolean;
};

export type SlotGroup = {
  id: WearableCategoryGroup;
  label: string;
  slots: SlotRow[];
  /** The group's slots that have no row yet, for its + menu. */
  addable: WearableCategoryInfo[];
};

/**
 * The panel's rows, by group: a row for each slot the avatar wears something in, for each face
 * slot when `showFaceSlots` (an NPC always has a face), and for each slot just added and not
 * chosen yet. `other` holds the list items no row shows: not wearables, unknown, or replaced by a
 * later item of their slot.
 */
export function getSlotGroups(
  rows: readonly WearableRow[],
  { showFaceSlots, pending }: { showFaceSlots: boolean; pending: ReadonlySet<WearableCategory> },
): { groups: SlotGroup[]; other: WearableRow[] } {
  const worn = getWornBySlot(rows.filter($ => !$.replacedBy));
  const shown = (category: WearableCategory) =>
    worn.has(category) || pending.has(category) || (showFaceSlots && isMandatorySlot(category));
  const groups = WEARABLE_CATEGORY_GROUPS.map(group => {
    const infos = WEARABLE_CATEGORIES.filter($ => $.group === group.id);
    return {
      ...group,
      slots: infos
        .filter($ => shown($.id))
        .map($ => ({
          category: $.id,
          label: $.label,
          worn: worn.get($.id),
          mandatory: isMandatorySlot($.id),
        })),
      addable: infos.filter($ => !shown($.id)),
    };
  });
  const other = rows.filter($ => $.invalid || !$.category || $.replacedBy);
  return { groups, other };
}

export function removeWearableAt(wearables: readonly string[], index: number): string[] {
  return wearables.filter((_, i) => i !== index);
}

/** `#AABBCC` → `AABBCC`, the form the avatar preview takes. */
export function toPreviewColor(color: Color3 | undefined, fallback: Color3): string {
  return toHex(color ?? fallback).replace('#', '');
}

/**
 * `expressionTriggerTimestamp` is a lamport counter, not a time: the first play is 0 and each
 * replay adds 1, which is how an explorer tells a new play from one it already ran.
 */
export function nextExpressionTimestamp(current: number | undefined): number {
  return current === undefined ? 0 : current + 1;
}

/**
 * What explorers show after an avatar's name: `#` and the last four characters of its `id`, or
 * `#0000` when the id is shorter (the Bevy explorer's nametag).
 */
export function getNametagSuffix(id: string | undefined): string {
  const chars = Array.from(id ?? '');
  return chars.length >= 4 ? `#${chars.slice(-4).join('')}` : '#0000';
}
