import { useEffect, useState } from 'react';

import { BUILT_IN_EMOTES } from '../../../lib/logic/emotes';
import { isWearableUrn } from '../../../lib/logic/wearables';
import type { AnimationItem } from './catalog';
import { fetchBuiltInAnimations, resolveCatalogEmote } from './catalog';

/** The animation `value` names (an `expressionTriggerId`), as far as it is known. */
export function useAnimation(value: string | undefined, sceneAnimations: readonly AnimationItem[]) {
  const [item, setItem] = useState<AnimationItem>();
  useEffect(() => {
    setItem(undefined);
    if (!value) return;
    let current = true;
    const scene = sceneAnimations.find($ => $.id === value);
    if (scene) {
      setItem(scene);
    } else if (isWearableUrn(value)) {
      void resolveCatalogEmote(value).then(
        found => current && setItem(found ?? { id: value, name: value, source: 'catalog' }),
      );
    } else if (/\.(glb|gltf)$/i.test(value)) {
      setItem({ id: value, name: value.split('/').pop() ?? value, source: 'scene' });
    } else {
      void fetchBuiltInAnimations(BUILT_IN_EMOTES).then(items => {
        if (!current) return;
        setItem(items.find($ => $.id === value) ?? { id: value, name: value, source: 'builtin' });
      });
    }
    return () => {
      current = false;
    };
  }, [value, sceneAnimations]);
  return item;
}
