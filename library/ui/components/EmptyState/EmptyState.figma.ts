// url=<DCL_FIGMA_FILE>?node-id=17663-106265
// source=components/EmptyState/EmptyState.tsx
// component=EmptyState
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

const title = instance.getString('title#17663:1')
const description = instance.getString('description#17663:2')
// The design's button is a nested button instance; the caller passes it, or nothing when the design hides it.
const actions = instance.getBoolean('show-button#17663:3', { true: ' actions={actions}', false: '' })

export default {
  // The icon is the caller's, drawn at 48px inside the 96px wash.
  example: figma.tsx`<EmptyState size="lg" iconWash icon={icon} title="${title}" subtitle="${description}"${actions} />`,
  imports: ["import { EmptyState } from '@dcl/one-ui'"],
  id: 'empty-state'
}
