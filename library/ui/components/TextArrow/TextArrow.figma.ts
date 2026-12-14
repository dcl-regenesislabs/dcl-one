// url=<DCL_FIGMA_FILE>?node-id=16726-123
// source=components/TextArrow/TextArrow.tsx
// component=TextArrow
// contract=1
// states=state
import figma from 'figma'

const instance = figma.selectedInstance
const arrow = instance.getEnum('arrow', { end: '', start: ' arrow="start"' })
const size = instance.getEnum('size', { sm: '', lg: ' size="lg"' })
const viewport = instance.getEnum('viewport', { desktop: '', mobile: ' viewport="mobile"' })

export default {
  example: figma.tsx`<TextArrow href={href} label={label}${arrow}${size}${viewport} />`,
  imports: ["import { TextArrow } from '@dcl/one-ui'"],
  id: 'text-arrow',
  metadata: { nestable: true }
}
