// url=<DCL_FIGMA_FILE>?node-id=19206-428
// source=components/FavoriteCounter/FavoriteCounter.tsx
// component=FavoriteCounter
// contract=1
// states=count#19206:0
import figma from 'figma'

const instance = figma.selectedInstance
// The count is the item's saves, read and formatted by the caller; hover is the pointer's state, not a prop.
const theme = instance.getEnum('theme', { light: '', dark: ' theme="dark"' })
const size = instance.getEnum('size', { md: '', sm: ' size="sm"' })
const selected = instance.getEnum('state', { default: '{false}', hover: '{false}', selected: '{true}' })

export default {
  example: figma.tsx`<FavoriteCounter selected=${selected}${theme}${size} count={count} aria-label={label} onToggle={onToggle} />`,
  imports: ["import { FavoriteCounter } from '@dcl/one-ui'"],
  id: 'favorite-counter',
  metadata: { nestable: true }
}
