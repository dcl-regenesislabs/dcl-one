import { describe, expect, it, vi } from 'vitest';

import { getSceneWearableCategory } from '../../../lib/logic/wearables';
import type { WearableItem } from './catalog';
import { fitsBodyShape } from './catalog';
import { BODY_SHAPE_B } from '../../../lib/logic/wearables';
import {
  addWearable,
  getPreviewUrns,
  getSlotGroups,
  isOtherCreatorsEmote,
  isOtherCreatorsWearable,
  getWornBySlot,
  toWearableRows,
  wearItem,
} from './utils';

const HELMET = 'urn:decentraland:matic:collections-v2:0xabc:1';
const HAT = 'urn:decentraland:matic:collections-v2:0xabc:2';
const TROUSERS = 'urn:decentraland:off-chain:base-avatars:f_brown_trousers';

const resolved = new Map<string, WearableItem>([
  [HELMET, { id: HELMET, name: 'Space Helmet', category: 'helmet', source: 'catalog' }],
  [HAT, { id: HAT, name: 'Wizard Hat', category: 'hat', source: 'catalog' }],
  [TROUSERS, { id: TROUSERS, name: 'Brown Trousers', category: 'lower_body', source: 'base' }],
]);

const categoryOf = (value: string) =>
  resolved.get(value)?.category ?? getSceneWearableCategory(value);

describe('toWearableRows', () => {
  describe('when the list mixes catalog URNs and scene files', () => {
    it('should describe each item with its name, slot and source', () => {
      const rows = toWearableRows([HELMET, 'assets/wearables/apron_upper_body.glb'], resolved);
      expect(
        rows.map(({ name, categoryLabel, source }) => ({ name, categoryLabel, source })),
      ).toEqual([
        { name: 'Space Helmet', categoryLabel: 'Helmet', source: 'catalog' },
        { name: 'apron', categoryLabel: 'Upper Body', source: 'scene' },
      ]);
    });
  });

  describe('when two items take the same slot', () => {
    it('should mark the earlier one as replaced by the later one', () => {
      const rows = toWearableRows(['old_hat.glb', HAT], resolved);
      expect(rows[0].replacedBy).toBe('Wizard Hat');
      expect(rows[1].replacedBy).toBeUndefined();
      expect(getWornBySlot(rows).get('hat')?.name).toBe('Wizard Hat');
    });
  });

  describe('when a URN is not known to any catalog', () => {
    it('should show the last part of the URN', () => {
      const [row] = toWearableRows(['urn:decentraland:matic:collections-v2:0xdef:7'], new Map());
      expect(row.name).toBe('7');
      expect(row.invalid).toBe(false);
    });
  });

  describe('when an item is neither a URN nor a wearable file', () => {
    it('should flag it as invalid', () => {
      const [row] = toWearableRows(['models/chair.glb'], resolved);
      expect(row.invalid).toBe(true);
    });
  });
});

describe('addWearable', () => {
  describe('when the avatar already wears something in that slot', () => {
    it('should replace it and put the new item last', () => {
      expect(
        addWearable([HAT, TROUSERS], { id: 'cap_hat.glb', category: 'hat' }, categoryOf),
      ).toEqual([TROUSERS, 'cap_hat.glb']);
    });
  });

  describe('when the item is already in the list', () => {
    it('should not add it twice', () => {
      expect(addWearable([HAT, TROUSERS], { id: HAT, category: 'hat' }, categoryOf)).toEqual([
        TROUSERS,
        HAT,
      ]);
    });
  });
});

describe('addWearable with a typed URN', () => {
  // A URN typed into the picker of one slot used to take that slot, and replace the shirt with a
  // hat. Its own slot comes from the catalog; until it does, it replaces nothing.
  describe('when the URN resolves to another slot than the one the picker is on', () => {
    it('should replace only what is in its own slot', () => {
      const SHIRT = 'urn:decentraland:off-chain:base-avatars:f_simple_yellow_tshirt';
      const of = (v: string) => (v === SHIRT ? 'upper_body' : categoryOf(v));
      expect(addWearable([SHIRT, HAT], { id: HELMET, category: 'helmet' }, of)).toEqual([
        SHIRT,
        HAT,
        HELMET,
      ]);
    });
  });

  describe('when no catalog knows the URN', () => {
    it('should add it without replacing anything', () => {
      const unknown = 'urn:decentraland:matic:collections-v2:0xdef:7';
      expect(addWearable([HAT, TROUSERS], { id: unknown }, categoryOf)).toEqual([
        HAT,
        TROUSERS,
        unknown,
      ]);
    });
  });
});

describe('wearItem', () => {
  describe('when the model has no slot in its name', () => {
    it('should put a copy named for the slot on, and leave the original file out of the list', async () => {
      const copyToSlotName = vi.fn(async () => 'models/jetpack_suit_upper_body.glb');
      const write = vi.fn();
      await wearItem(
        { id: 'models/jetpack_suit.glb', category: 'upper_body', needsSlotName: true },
        { copyToSlotName, read: () => [TROUSERS], write, categoryOf },
      );
      expect(copyToSlotName).toHaveBeenCalledWith('models/jetpack_suit.glb', 'upper_body');
      expect(write).toHaveBeenCalledWith([TROUSERS, 'models/jetpack_suit_upper_body.glb']);
    });

    it('should keep an edit made to the list while the copy was written', async () => {
      let list: string[] = [TROUSERS];
      const write = vi.fn();
      await wearItem(
        { id: 'models/jetpack_suit.glb', category: 'upper_body', needsSlotName: true },
        {
          copyToSlotName: async () => {
            list = [TROUSERS, HAT]; // another edit lands during the copy
            return 'models/jetpack_suit_upper_body.glb';
          },
          read: () => list,
          write,
          categoryOf,
        },
      );
      expect(write).toHaveBeenCalledWith([TROUSERS, HAT, 'models/jetpack_suit_upper_body.glb']);
    });

    it('should change nothing when the copy fails', async () => {
      const write = vi.fn();
      await wearItem(
        { id: 'models/jetpack_suit.glb', category: 'upper_body', needsSlotName: true },
        { copyToSlotName: async () => undefined, read: () => [TROUSERS], write, categoryOf },
      );
      expect(write).not.toHaveBeenCalled();
    });
  });
});

describe('getSlotGroups', () => {
  const groupsOf = (wearables: string[], showFaceSlots: boolean, pending = new Set<never>()) =>
    getSlotGroups(toWearableRows(wearables, resolved), { showFaceSlots, pending });

  describe('when an NPC wears trousers and a hat', () => {
    const { groups } = groupsOf([TROUSERS, HAT], true);
    const slotsOf = (id: string) => groups.find($ => $.id === id)!.slots.map($ => $.category);

    it('should show the face slots, which it always has, under Head', () => {
      expect(slotsOf('head')).toEqual(['eyebrows', 'eyes', 'mouth']);
    });

    it('should show each worn item under its group', () => {
      expect(slotsOf('body')).toEqual(['lower_body']);
      expect(slotsOf('accessories')).toEqual(['hat']);
    });

    it("should offer the group's other slots in its + menu", () => {
      const accessories = groups.find($ => $.id === 'accessories')!;
      expect(accessories.addable.map($ => $.id)).not.toContain('hat');
      expect(accessories.addable.map($ => $.id)).toContain('helmet');
    });

    it('should mark the face slots as mandatory', () => {
      const head = groups.find($ => $.id === 'head')!;
      expect(head.slots.every($ => $.mandatory)).toBe(true);
    });
  });

  describe('when the list is on a player', () => {
    it('should show no face slots the list leaves out', () => {
      const { groups } = groupsOf([TROUSERS], false);
      expect(groups.find($ => $.id === 'head')!.slots).toEqual([]);
    });
  });

  describe('when a slot was just added and has no item yet', () => {
    it('should show its row', () => {
      const { groups } = getSlotGroups(toWearableRows([], resolved), {
        showFaceSlots: false,
        pending: new Set(['tiara'] as const),
      });
      expect(groups.find($ => $.id === 'accessories')!.slots.map($ => $.category)).toEqual([
        'tiara',
      ]);
    });
  });

  describe('when the list has items no row shows', () => {
    it('should list them apart: not wearables, and replaced ones', () => {
      const { other } = groupsOf(['models/chair.glb', 'old_hat.glb', HAT], true);
      expect(other.map($ => $.value)).toEqual(['models/chair.glb', 'old_hat.glb']);
    });
  });
});

describe('fitsBodyShape', () => {
  it('should keep an item made for the body, whether it names the body by URN or by name', () => {
    expect(fitsBodyShape({ bodyShapes: [BODY_SHAPE_B] }, BODY_SHAPE_B)).toBe(true);
    expect(fitsBodyShape({ bodyShapes: ['BaseFemale'] }, BODY_SHAPE_B)).toBe(true);
  });

  it('should drop an item made only for the other body', () => {
    expect(fitsBodyShape({ bodyShapes: ['BaseMale'] }, BODY_SHAPE_B)).toBe(false);
    expect(
      fitsBodyShape(
        { bodyShapes: ['urn:decentraland:off-chain:base-avatars:BaseMale'] },
        BODY_SHAPE_B,
      ),
    ).toBe(false);
  });

  it("should keep every item for a player's own body, and an item that names none", () => {
    expect(fitsBodyShape({ bodyShapes: ['BaseMale'] }, '')).toBe(true);
    expect(fitsBodyShape({}, BODY_SHAPE_B)).toBe(true);
  });
});

describe('the other-creator warning', () => {
  it('should flag a wearable URN outside the base avatars', () => {
    expect(isOtherCreatorsWearable(HAT)).toBe(true);
    expect(isOtherCreatorsWearable(TROUSERS)).toBe(false);
    expect(isOtherCreatorsWearable('assets/wearables/cap_hat.glb')).toBe(false);
  });

  it('should flag an emote URN outside the base collections', () => {
    expect(isOtherCreatorsEmote('urn:decentraland:matic:collections-v2:0xabc:0')).toBe(true);
    expect(isOtherCreatorsEmote('urn:decentraland:off-chain:base-emotes:wave')).toBe(false);
    expect(isOtherCreatorsEmote('urn:decentraland:off-chain:base-scene-emotes:punch')).toBe(false);
  });

  it('should not flag a built-in name or a scene animation file', () => {
    expect(isOtherCreatorsEmote('wave')).toBe(false);
    expect(isOtherCreatorsEmote('assets/emotes/dance_emote.glb')).toBe(false);
    expect(isOtherCreatorsEmote(undefined)).toBe(false);
  });
});

describe('getPreviewUrns', () => {
  describe('when the avatar wears nothing', () => {
    it('should still show the face an explorer adds', () => {
      expect(getPreviewUrns([], BODY_SHAPE_B)).toEqual([
        'urn:decentraland:off-chain:base-avatars:f_eyes_00',
        'urn:decentraland:off-chain:base-avatars:f_eyebrows_00',
        'urn:decentraland:off-chain:base-avatars:f_mouth_00',
      ]);
    });
  });

  describe('when the list holds scene files and replaced items', () => {
    it('should keep only the URNs the avatar wears', () => {
      const rows = toWearableRows(['old_hat.glb', HAT, 'apron_upper_body.glb'], resolved);
      expect(getPreviewUrns(rows, BODY_SHAPE_B)).toContain(HAT);
      expect(getPreviewUrns(rows, BODY_SHAPE_B)).not.toContain('apron_upper_body.glb');
    });
  });
});

describe('base outfit items', () => {
  it('should read their slot before the catalog answers', () => {
    const [row] = toWearableRows(['urn:decentraland:off-chain:base-avatars:bun_shoes'], new Map());
    expect(row.category).toBe('feet');
    expect(row.source).toBe('base');
  });
});
