// url=<DCL_FIGMA_FILE>?node-id=16810-199
// source=components/SegmentedSwitch/SegmentedSwitch.tsx
// component=SegmentedSwitchText
// contract=1
// states=state,first label#16810:0,second label#16810:43

// Hand-written component: hover, pressed and disabled follow the browser and `disabled`, so `state` is not a prop.
// The two labels are the caller's `options`.
import figma from 'figma'
const instance = figma.selectedInstance
const value = instance.getEnum('selected', { first: '{options[0].value}', second: '{options[1].value}' })
const size = instance.getEnum('size', { lg: 'lg', md: 'md', sm: 'sm', xs: 'xs', xxs: 'xxs' })
const device = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })

export default {
  example: figma.tsx`<SegmentedSwitchText aria-label={label} options={options} value=${value} onChange={onChange} size="${size}" device="${device}" />`,
  imports: ["import { SegmentedSwitchText } from '@dcl/one-ui'"],
  id: 'segmented-switch-text',
  metadata: { nestable: true }
}
