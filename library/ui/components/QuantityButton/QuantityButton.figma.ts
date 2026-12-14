// url=<DCL_FIGMA_FILE>?node-id=18169-433
// source=components/QuantityButton/QuantityButton.tsx
// component=QuantityButton
// contract=1
// states=icon#18169:0
import figma from 'figma'

const instance = figma.selectedInstance
const size = instance.getEnum('size', { md: '', sm: ' size="sm"' })
const state = instance.getEnum('state', {
  default: '',
  hover: ' forceState="hover"',
  pressed: ' forceState="pressed"',
  disabled: ' disabled'
})
export default {
  example: figma.tsx`<QuantityButton direction={direction} label={label} onClick={onClick}${size}${state} />`,
  imports: ["import { QuantityButton } from '@dcl/one-ui'"],
  id: 'quantity-button',
  metadata: { nestable: true }
}
