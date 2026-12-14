// url=<DCL_FIGMA_FILE>?node-id=16192-306
// source=components/CardActionButton/CardActionButton.tsx
// component=CardActionButton
// contract=1
// states=icon#16192:0,icon-pressed#16309:0
import figma from 'figma'

const instance = figma.selectedInstance
const size = instance.getEnum('size', { xl: 'xl', lg: 'lg', md: 'md', sm: 'sm' })
const viewport = instance.getEnum('viewport', { desktop: 'desktop', mobile: 'mobile' })
const state = instance.getEnum('state', {
  default: '',
  hover: '',
  Pressed: ' aria-pressed',
  disabled: ' disabled'
})
const container = instance.getBoolean('container#16814:0', { true: '', false: ' container={false}' })

export default {
  example: figma.tsx`<CardActionButton appearance="toggle" size="${size}" viewport="${viewport}" aria-label={label} onClick={onClick}${container}${state} />`,
  imports: ["import { CardActionButton } from '@dcl/one-ui'"],
  id: 'toggle-icon-button',
  metadata: { nestable: true }
}
