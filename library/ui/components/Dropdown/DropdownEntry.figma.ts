// url=<DCL_FIGMA_FILE>?node-id=16855-1284
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
// states=State
import figma from 'figma'
const instance = figma.selectedInstance

// An entry is one of a `white` Dropdown's options, not a component of its own: it takes the entry's label, and a
// disabled entry is a disabled option. Only a Selected entry is the chosen value, drawn in orange with the check.
// Show icon gives the option its 16px picture (`icon`); which picture the Icon swap holds is the caller's, and the
// entry's Label is that option's `label`. The semi-transparent theme and the mobile size have no contract on this
// mapping.
const theme = instance.getEnum('Theme', { White: ' variant="white"' })
const icon = instance.getBoolean('Show icon#16855:9', { true: ', icon', false: '' })
const state = instance.getEnum('State', {
  Idle: ' }]} value={null}',
  Hover: ' }]} value={null}',
  Selected: ' }]} value={entry}',
  Disabled: ', disabled: true }]} value={null}'
})
const viewport = instance.getEnum('Viewport', { Desktop: '' })

export default {
  example: figma.tsx`<Dropdown label={label} options={[{ value: entry, label${icon}${state} onChange={onChange}${theme}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-entry',
  metadata: { nestable: true }
}
