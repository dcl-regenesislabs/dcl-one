// url=<DCL_FIGMA_FILE>?node-id=16726-88
// source=components/NavArrow/NavArrow.tsx
// component=NavArrow
// contract=1
// states=state,viewport
import figma from 'figma'

const instance = figma.selectedInstance
const direction = instance.getEnum('direction', {
  left: ' direction="left"',
  right: ' direction="right"'
})
const appearance = instance.getEnum('background', { filled: '', none: ' appearance="none"' })
const viewport = instance.getEnum('viewport', { desktop: '', mobile: ' viewport="mobile"' })
const state = instance.getEnum('state', {
  default: '',
  hover: '',
  pressed: '',
  disabled: ' disabled'
})

export default {
  example: figma.tsx`<NavArrow aria-label={label}${direction}${appearance}${viewport}${state} />`,
  imports: ["import { NavArrow } from '@dcl/one-ui'"],
  id: 'nav-arrow'
}
