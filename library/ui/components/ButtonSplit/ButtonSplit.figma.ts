// url=<DCL_FIGMA_FILE>?node-id=14113-6829
// source=components/ButtonSplit/ButtonSplit.tsx
// component=ButtonSplit
// contract=1
// states=part
import figma from 'figma'

const instance = figma.selectedInstance
const variant = instance.getEnum('type', { primary: 'primary', secondary: 'secondary' })
const size = instance.getEnum('size', { xl: 'xl', lg: 'lg', md: 'md', sm: 'sm' })
const viewport = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })
// `part` (which half is hovered or pressed) is left to the caller: the reader takes literal options only, so a forced
// state is drawn on the main part. `open` is the menu's own state (aria-expanded), not a prop.
const state = instance.getEnum('state', {
  default: '',
  hover: ' forceState={{ part: "main", state: "hover" }}',
  pressed: ' forceState={{ part: "main", state: "pressed" }}',
  disabled: ' disabled',
  open: ''
})

export default {
  example: figma.tsx`<ButtonSplit variant="${variant}" size="${size}" viewport="${viewport}"${state} label={label} menuLabel={menuLabel} items={items} />`,
  imports: ["import { ButtonSplit } from '@dcl/one-ui'"],
  id: 'button-split',
  metadata: { nestable: true }
}
