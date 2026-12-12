// url=<DCL_FIGMA_FILE>?node-id=16855-1530
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

// The panel is the list an open light Dropdown draws under its trigger; its rows are the caller's options. The
// semi-transparent theme and the mobile size have no Dropdown contract yet.
const theme = instance.getEnum('Theme', { White: '' })
const viewport = instance.getEnum('Viewport', { Desktop: '' })

export default {
  example: figma.tsx`<Dropdown label={label} options={options} value={value} onChange={onChange}${theme}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-panel',
  metadata: { nestable: true }
}
