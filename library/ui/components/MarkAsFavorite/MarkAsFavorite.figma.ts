// url=<DCL_FIGMA_FILE>?node-id=8706-7405
// source=components/MarkAsFavorite/MarkAsFavorite.tsx
// component=MarkAsFavorite
// contract=1
import figma from 'figma'

const instance = figma.selectedInstance
const size = instance.getEnum('size', { xl: 'xl', lg: 'lg', md: 'md', sm: 'sm' })
const viewport = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })
// Hover is the pointer's state, not a prop.
const state = instance.getEnum('Stat', {
  default: ' selected={false}',
  Hover: ' selected={false}',
  Selected: ' selected',
  Blocked: ' selected={false} blocked'
})

export default {
  example: figma.tsx`<MarkAsFavorite size="${size}" viewport="${viewport}"${state} aria-label={label} onClick={onToggle} />`,
  imports: ["import { MarkAsFavorite } from '@dcl/one-ui'"],
  id: 'mark-as-favorite',
  metadata: { nestable: true }
}
