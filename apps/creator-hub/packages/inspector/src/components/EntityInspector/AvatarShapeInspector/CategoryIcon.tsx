import type { CSSProperties } from 'react';

import type { WearableCategory } from '../../../lib/logic/wearables';
import { CATEGORY_ICON_ART } from './categoryIconArt';

/**
 * A wearable slot's icon: the explorer's backpack art (Figma `backpack/*`), drawn in
 * `currentColor` so it takes the colour of the text around it. 1em square unless `size` says.
 */
export function CategoryIcon({
  category,
  className,
  size = '1em',
}: {
  category?: WearableCategory;
  className?: string;
  size?: number | string;
}) {
  const art = `url(${CATEGORY_ICON_ART[category ?? 'upper_body']})`;
  const style: CSSProperties = {
    display: 'inline-block',
    flex: '0 0 auto',
    width: size,
    height: size,
    backgroundColor: 'currentColor',
    maskImage: art,
    WebkitMaskImage: art,
    maskRepeat: 'no-repeat',
    WebkitMaskRepeat: 'no-repeat',
    maskPosition: 'center',
    WebkitMaskPosition: 'center',
    maskSize: 'contain',
    WebkitMaskSize: 'contain',
  };
  return (
    <span
      className={className}
      style={style}
      aria-hidden="true"
    />
  );
}
