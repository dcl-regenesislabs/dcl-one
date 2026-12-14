// url=<DCL_FIGMA_FILE>?node-id=16855-1284
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
// states=State
import figma from 'figma'
const instance = figma.selectedInstance

// An entry is one of Dropdown's options, not a component of its own: it takes the entry's label, and a disabled
// entry is a disabled option. Only a Selected entry is the chosen value. Option icons, the semi-transparent theme and the
// mobile size have no Dropdown contract yet.
const theme = instance.getEnum('Theme', { White: '' })
const state = instance.getEnum('State', {
  Idle: ' }]} value={null}',
  Hover: ' }]} value={null}',
  Selected: ' }]} value={entry}',
  Disabled: ', disabled: true }]} value={null}'
})
const viewport = instance.getEnum('Viewport', { Desktop: '' })

export default {
  example: figma.tsx`<Dropdown label={label} options={[{ value: entry, label${state} onChange={onChange}${theme}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-entry',
  metadata: { nestable: true }
}
