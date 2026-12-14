// The explorer's backpack category icons (`library/ui/apps/hud/assets/category-icons`, which the
// Figma `backpack/*` icons draw too), copied beside this file. `categoryIconArt.spec.ts` checks
// they stay the same as the explorer's files. White on transparent: drawn as a mask in
// `currentColor`.
import type { WearableCategory } from '../../../lib/logic/wearables';

import earring from './categoryIcons/earring.png';
import eyebrows from './categoryIcons/eyebrows.png';
import eyes from './categoryIcons/eyes.png';
import eyewear from './categoryIcons/eyewear.png';
import facialHair from './categoryIcons/facial_hair.png';
import feet from './categoryIcons/feet.png';
import hair from './categoryIcons/hair.png';
import handsWear from './categoryIcons/hands_wear.png';
import hat from './categoryIcons/hat.png';
import helmet from './categoryIcons/helmet.png';
import lowerBody from './categoryIcons/lower_body.png';
import mask from './categoryIcons/mask.png';
import mouth from './categoryIcons/mouth.png';
import skin from './categoryIcons/skin.png';
import tiara from './categoryIcons/tiara.png';
import topHead from './categoryIcons/top_head.png';
import upperBody from './categoryIcons/upper_body.png';

export const CATEGORY_ICON_ART: Record<WearableCategory, string> = {
  earring,
  eyebrows,
  eyes,
  eyewear,
  facial_hair: facialHair,
  feet,
  hair,
  hands_wear: handsWear,
  hat,
  helmet,
  lower_body: lowerBody,
  mask,
  mouth,
  skin,
  tiara,
  top_head: topHead,
  upper_body: upperBody,
};
