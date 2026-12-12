// url=<DCL_FIGMA_FILE>?node-id=17102-3656
// source=components/RarityTag/RarityTag.tsx
// component=RarityTag
// contract=1
// states=count-text#17102:56
import figma from 'figma'

const instance = figma.selectedInstance
const rarity = instance.getEnum('rarity', {
  base: 'base',
  common: 'common',
  uncommon: 'uncommon',
  rare: 'rare',
  epic: 'epic',
  legendary: 'legendary',
  exotic: 'exotic',
  mythic: 'mythic',
  unique: 'unique'
})
const appearance = instance.getEnum('style', {
  solid: 'solid',
  'semi-transparent': 'semi-transparent'
})
const viewport = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })
// The count-text property is design copy. The caller provides the item's numeric supply and localized labels.
const count = instance.getEnum('count', { false: '', true: ' count={supply}' })

export default {
  example: figma.tsx`<RarityTag rarity="${rarity}" appearance="${appearance}" viewport="${viewport}" label={label}${count} />`,
  imports: ["import { RarityTag } from '@dcl/one-ui'"],
  id: 'rarity-tag',
  metadata: { nestable: true }
}
