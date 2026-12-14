// url=<DCL_FIGMA_FILE>?node-id=18084-304486
// source=components/QuantityStepper/QuantityStepper.tsx
// component=QuantityStepper
// contract=1
// states=value#17893:0
import figma from 'figma'

const instance = figma.selectedInstance
const size = instance.getEnum('size', { md: '', sm: ' size="sm"' })
const state = instance.getEnum('state', { default: '', disabled: ' disabled' })
export default {
  example: figma.tsx`<QuantityStepper value={value} onChange={onQuantityChange} label={quantityLabel} decreaseLabel={decreaseLabel} increaseLabel={increaseLabel}${size}${state} />`,
  imports: ["import { QuantityStepper } from '@dcl/one-ui'"],
  id: 'quantity-stepper',
  metadata: { nestable: true }
}
