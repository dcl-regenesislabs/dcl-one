// url=<DCL_FIGMA_FILE>?node-id=16856-1434
// source=components/Dropdown/Dropdown.tsx
// component=Dropdown
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

// The field is Dropdown's `white` variant: its title above the trigger is `label`, Show description shows
// `description` under it, and the info mark is the help button, independent of the description, whose text the
// design does not give. A title to the left of the trigger and the mobile size have no Dropdown contract yet.
const layout = instance.getEnum('Layout', { Top: ' variant="white"' })
const viewport = instance.getEnum('Viewport', { Desktop: '' })
const labelHidden = instance.getBoolean('Show title#16856:6', { true: '', false: ' labelHidden' })
const help = instance.getBoolean('Show info#16856:12', { true: ' help={help}', false: '' })
const title = instance.getString('Title#16856:0')
const description = instance.getBoolean('Show description#16856:9', { true: ' description={description}', false: '' })

export default {
  example: figma.tsx`<Dropdown label="${title}" options={options} value={value} onChange={onChange}${labelHidden}${description}${help}${layout}${viewport} />`,
  imports: ["import { Dropdown } from '@dcl/one-ui'"],
  id: 'dropdown-field'
}
