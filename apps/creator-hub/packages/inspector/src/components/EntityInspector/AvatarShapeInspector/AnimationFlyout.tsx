import { useEffect, useState } from 'react';

import { BUILT_IN_EMOTES } from '../../../lib/logic/emotes';
import { isWearableUrn } from '../../../lib/logic/wearables';
import type { AnimationItem } from './catalog';
import { fetchBuiltInAnimations, searchCatalogEmotes } from './catalog';
import { Emotes } from './designIcons';
import { Flyout, FlyoutSection, ItemTile, NoneTile } from './Flyout';
import { useCatalogSearch } from './useCatalogSearch';

type Props = {
  open: boolean;
  anchor: HTMLElement | null;
  /** The current `expressionTriggerId`. */
  value?: string;
  /** The scene's `_emote.glb` files. */
  sceneAnimations: readonly AnimationItem[];
  /** Sets the animation and plays it; undefined plays none. */
  onSelect: (id: string | undefined) => void;
  onClose: () => void;
};

function matches(item: AnimationItem, search: string) {
  const term = search.trim().toLowerCase();
  return !term || item.name.toLowerCase().includes(term) || item.id.toLowerCase().includes(term);
}

/**
 * The animation picker: the scene's animation files and the built-in animations; searching also
 * lists published emotes. A pasted emote URN or `.glb` path is offered as is.
 */
export function AnimationFlyout({
  open,
  anchor,
  value,
  sceneAnimations,
  onSelect,
  onClose,
}: Props) {
  const [search, setSearch] = useState('');
  const [builtIn, setBuiltIn] = useState<AnimationItem[]>([]);
  useEffect(() => setSearch(''), [open]);

  useEffect(() => {
    if (!open) return;
    let current = true;
    void fetchBuiltInAnimations(BUILT_IN_EMOTES).then(items => current && setBuiltIn(items));
    return () => {
      current = false;
    };
  }, [open]);

  const term = search.trim();
  const pasted = isWearableUrn(term) || /\.(glb|gltf)$/i.test(term) ? term : undefined;
  const catalog = useCatalogSearch(open && !pasted ? term : '', searchCatalogEmotes);
  const scene = sceneAnimations.filter($ => matches($, search));
  const builtInMatches = builtIn.filter($ => matches($, search));

  const tile = (item: AnimationItem, meta?: string) => (
    <ItemTile
      key={item.id}
      name={item.name}
      thumbnail={item.thumbnail}
      icon={<Emotes />}
      rarity={item.rarity}
      meta={meta}
      title={item.id}
      selected={item.id === value}
      onClick={() => onSelect(item.id)}
    />
  );

  const noMatches =
    !!term &&
    !pasted &&
    !scene.length &&
    !builtInMatches.length &&
    !catalog.items.length &&
    !catalog.loading &&
    !catalog.error &&
    builtIn.length > 0;

  return (
    <Flyout
      open={open}
      anchor={anchor}
      title="Animation"
      search={search}
      onSearch={setSearch}
      placeholder="Search by name, or paste URN / .glb path"
      onClose={onClose}
      noMatches={noMatches}
    >
      {pasted ? (
        <FlyoutSection title={isWearableUrn(pasted) ? 'From URN' : 'From path'}>
          {tile({
            id: pasted,
            name: pasted.split(/[:/]/).pop() ?? pasted,
            source: isWearableUrn(pasted) ? 'catalog' : 'scene',
          })}
        </FlyoutSection>
      ) : (
        <>
          <FlyoutSection
            title="In this scene"
            empty={
              term
                ? 'No results'
                : 'No animation files in the scene. An animation file is a GLB named name_emote.glb, like the ones Import Assets makes.'
            }
          >
            {scene.map($ => tile($, $.id.split('/').pop()))}
          </FlyoutSection>
          <FlyoutSection
            title="Built-in"
            loading={!builtIn.length}
          >
            {!term && (
              <NoneTile
                key="none"
                selected={!value}
                onClick={() => onSelect(undefined)}
              />
            )}
            {builtInMatches.map($ => tile($))}
          </FlyoutSection>
          {term && (
            <FlyoutSection
              title="Catalog"
              loading={catalog.loading}
              error={catalog.error}
            >
              {catalog.items.map($ => tile($))}
            </FlyoutSection>
          )}
        </>
      )}
    </Flyout>
  );
}
