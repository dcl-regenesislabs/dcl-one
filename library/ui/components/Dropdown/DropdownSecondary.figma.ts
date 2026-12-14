// url=<DCL_FIGMA_FILE>?node-id=16864-1552
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
// states=State
import figma from 'figma'
const instance = figma.selectedInstance

// Dropdown's `secondary` variant: the label sits inside the trigger before the value text. The secondary trigger always
// draws that label, so a hidden label and the mobile size have no Dropdown contract yet.
const state = instance.getEnum('State', { Default: '', Hover: '', Open: '', Disabled: ' disabled' })
const viewport = instance.getEnum('Viewport', { Desktop: '' })
const label = instance.getString('Label#16864:0')
const valueText = instance.getString('Value#16864:5')

export default {
  example: figma.tsx`<Dropdown variant="secondary" label="${label}" placeholder="${valueText}" options={options} value={value} onChange={onChange}${state}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-secondary'
}
