// url=<DCL_FIGMA_FILE>?node-id=5324-1731
// source=components/ToggleIconTextButton/ToggleIconTextButton.tsx
// component=ToggleIconTextButton
// contract=1
// states=state,viewport,icon#17586:113
import figma from 'figma'

const instance = figma.selectedInstance
// The icon is the caller's own glyph; the label is the design's copy, localized by the caller.
const product = instance.getEnum('product', { web: '', explorer: ' product="explorer"' })
const size = instance.getEnum('size', {
  xl: ' size="xl"',
  lg: ' size="lg"',
  md: '',
  sm: ' size="sm"'
})
const selected = instance.getEnum('selected', { false: '{false}', true: '{true}' })
const viewport = instance.getEnum('viewport', { desktop: '', mobile: ' viewport="mobile"' })
const label = instance.getString('label#17586:0')
const state = instance.getEnum('state', {
  default: '',
  hover: '',
  pressed: '',
  disabled: ' disabled'
})

export default {
  example: figma.tsx`<ToggleIconTextButton label="${label}" icon={icon} selected=${selected}${product}${size}${viewport}${state} onClick={onToggle} />`,
  imports: ["import { ToggleIconTextButton } from '@dcl/one-ui'"],
  id: 'toggle-icon-text-button',
  metadata: { nestable: true }
}
