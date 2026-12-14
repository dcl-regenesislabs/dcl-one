// url=<DCL_FIGMA_FILE>?node-id=16974-438
// source=components/Tabs/Tabs.tsx
// component=Tabs
// contract=1
// states=Hover
import figma from 'figma'
const instance = figma.selectedInstance

const selected = instance.getEnum('Active', { False: '', True: ' selected' })
const device = instance.getEnum('Device', { Desktop: 'desktop', Mobile: 'mobile' })
const notification = instance.getEnum('Notification', { False: '' })
const icon = instance.getEnum('Icon', { False: '' })
const labelLayer = instance.findText('TAB')
const label = labelLayer.type === 'TEXT' ? labelLayer.textContent : ''

export default {
  example: figma.tsx`<Tabs label="${label}" device="${device}"${selected}${notification}${icon} />`,
  imports: ["import { Tabs } from '@dcl/one-ui'"],
  id: 'tab-horizontal',
  metadata: { nestable: true }
}
