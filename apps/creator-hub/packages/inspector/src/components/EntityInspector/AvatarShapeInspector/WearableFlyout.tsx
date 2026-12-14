import { useEffect, useMemo, useState } from 'react';
import type { ReactNode } from 'react';

import type { WearableCategory } from '../../../lib/logic/wearables';
import {
  getCategoryLabel,
  getSceneWearableCategory,
  getSceneWearableName,
  isSceneWearableCategory,
  isWearableUrn,
} from '../../../lib/logic/wearables';
import type { WearableItem } from './catalog';
import { resolveWearables } from './catalog';
import { CategoryIcon } from './CategoryIcon';
import { Flyout, FlyoutSection, ItemTile, NoneTile } from './Flyout';
import { useWearableSearch } from './useWearableSearch';
import type { WearItem } from './utils';
import { getSlotFileName } from './utils';

type Props = {
  open: boolean;
  anchor: HTMLElement | null;
  category: WearableCategory;
  /** The avatar's body shape; empty for a player's own. */
  bodyShape: string;
  /** What the slot holds now, highlighted. */
  wornId?: string;
  /** Eyes, eyebrows and mouth: None brings back the base item instead of emptying the slot. */
  mandatory: boolean;
  /** Scene files named `name_category.glb`, and rigged models whose name gives no slot. */
  sceneWearables: readonly WearableItem[];
  /** The slot's colour field, for a slot that takes one. */
  color?: ReactNode;
  onSelect: (item: WearItem) => void;
  onClear: () => void;
  onClose: () => void;
};

/** A URN typed or pasted into the search, as far as the catalogs know it. */
function usePastedUrn(urn: string | undefined) {
  const [item, setItem] = useState<WearableItem | null>();
  useEffect(() => {
    setItem(undefined);
    if (!urn) return;
    let current = true;
    void resolveWearables([urn]).then(([found]) => current && setItem(found ?? null));
    return () => {
      current = false;
    };
  }, [urn]);
  return item;
}

/**
 * The wearable picker of one slot (Figma `assets-flyout` › wearable menu). Lists the scene's
 * wearables and the base ones; searching also lists the catalog's. A pasted URN or `.glb` path is
 * offered as is, in the slot it really takes.
 */
export function WearableFlyout({
  open,
  anchor,
  category,
  bodyShape,
  wornId,
  mandatory,
  sceneWearables,
  color,
  onSelect,
  onClear,
  onClose,
}: Props) {
  const [search, setSearch] = useState('');
  useEffect(() => setSearch(''), [category, open]);

  const term = search.trim();
  const pastedUrn = isWearableUrn(term) ? term : undefined;
  const pastedPath = !pastedUrn && /\.glb$/i.test(term) ? term : undefined;
  const nameSearch = pastedUrn || pastedPath ? '' : search;
  const results = useWearableSearch(
    open && !pastedUrn && !pastedPath,
    category,
    nameSearch,
    sceneWearables,
    bodyShape,
  );
  const urnItem = usePastedUrn(pastedUrn);
  const label = getCategoryLabel(category);
  const isWorn = (id: string) => !!wornId && id.toLowerCase() === wornId.toLowerCase();

  const tile = (item: WearableItem) => (
    <ItemTile
      key={item.id}
      name={item.name}
      thumbnail={item.thumbnail}
      icon={<CategoryIcon category={item.category} />}
      rarity={item.rarity}
      title={item.id}
      meta={item.needsSlotName ? `Adds ${getSlotFileName(item.id, category)}` : undefined}
      selected={isWorn(item.id)}
      onClick={() => onSelect({ id: item.id, category, needsSlotName: item.needsSlotName })}
    />
  );

  const noMatches =
    !!term &&
    !pastedUrn &&
    !pastedPath &&
    !results.scene.length &&
    !results.base.items.length &&
    !results.catalog.items.length &&
    !results.base.loading &&
    !results.catalog.loading &&
    !results.base.error &&
    !results.catalog.error;

  const pasted = useMemo(() => {
    if (pastedUrn) {
      const slot = urnItem?.category;
      return (
        <FlyoutSection
          title="From URN"
          loading={urnItem === undefined}
        >
          {urnItem !== undefined && (
            <ItemTile
              name={urnItem?.name ?? pastedUrn.split(':').pop() ?? pastedUrn}
              thumbnail={urnItem?.thumbnail}
              icon={<CategoryIcon category={slot} />}
              rarity={urnItem?.rarity}
              title={pastedUrn}
              meta={
                !slot
                  ? 'Slot unknown: replaces nothing'
                  : slot !== category
                    ? `Goes to ${getCategoryLabel(slot)}`
                    : undefined
              }
              selected={isWorn(pastedUrn)}
              // its own slot, not this flyout's: a hat URN typed here must not take the shirt off
              onClick={() => onSelect({ id: pastedUrn, category: slot })}
            />
          )}
        </FlyoutSection>
      );
    }
    if (pastedPath) {
      const slot = getSceneWearableCategory(pastedPath);
      return (
        <FlyoutSection
          title="From path"
          empty="Explorers don't read this path as a wearable. Use the path from the project folder (assets/…), of a file named name_category.glb."
        >
          {slot && (
            <ItemTile
              name={getSceneWearableName(pastedPath)}
              icon={<CategoryIcon category={slot} />}
              title={pastedPath}
              meta={slot !== category ? `Goes to ${getCategoryLabel(slot)}` : undefined}
              selected={isWorn(pastedPath)}
              onClick={() => onSelect({ id: pastedPath, category: slot })}
            />
          )}
        </FlyoutSection>
      );
    }
    return null;
  }, [pastedUrn, pastedPath, urnItem, category, wornId, onSelect]);

  return (
    <Flyout
      open={open}
      anchor={anchor}
      title={label}
      headerExtra={color}
      search={search}
      onSearch={setSearch}
      placeholder="Search by name, or paste URN / .glb path"
      onClose={onClose}
      noMatches={noMatches}
    >
      {pasted ?? (
        <>
          <FlyoutSection
            title="In this scene"
            empty={
              isSceneWearableCategory(category)
                ? term
                  ? 'No results'
                  : `No ${label.toLowerCase()} models in the scene. A wearable is a GLB rigged to the avatar skeleton; import one into Local Assets.`
                : `${label} is a texture, not a model, so a scene file can't fill it.`
            }
          >
            {results.scene.map(tile)}
          </FlyoutSection>
          <FlyoutSection
            title="Base"
            loading={results.base.loading}
            error={results.base.error}
          >
            {!term && (
              <NoneTile
                key="none"
                label={mandatory ? 'Default' : 'None'}
                selected={!wornId}
                onClick={onClear}
              />
            )}
            {results.base.items.map(tile)}
          </FlyoutSection>
          {term && (
            <FlyoutSection
              title="Catalog"
              loading={results.catalog.loading}
              error={results.catalog.error}
            >
              {results.catalog.items.map(tile)}
            </FlyoutSection>
          )}
        </>
      )}
    </Flyout>
  );
}
