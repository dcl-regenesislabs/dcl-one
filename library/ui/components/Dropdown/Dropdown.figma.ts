// url=<DCL_FIGMA_FILE>?node-id=16855-1389
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
// states=State
import figma from 'figma'
const instance = figma.selectedInstance

// The trigger is the closed field of the light Dropdown; its text is the placeholder shown before a choice, and Open
// is the look it draws while its list is open. The
// semi-transparent theme, the trigger icon and the mobile size have no Dropdown contract yet, so they stay unmapped.
const theme = instance.getEnum('Theme', { White: '' })
const state = instance.getEnum('State', { Default: '', Hover: '', Open: '', Disabled: ' disabled' })
const viewport = instance.getEnum('Viewport', { Desktop: '' })
const label = instance.getString('Label#16855:27')

export default {
  example: figma.tsx`<Dropdown label={label} placeholder="${label}" options={options} value={value} onChange={onChange}${theme}${state}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-trigger'
}
