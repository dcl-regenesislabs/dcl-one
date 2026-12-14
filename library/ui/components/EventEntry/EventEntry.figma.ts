// url=<DCL_FIGMA_FILE>?node-id=8034-2357
// source=components/EventEntry/EventEntry.tsx
// component=EventEntry
// contract=1
import figma from 'figma'

// Figma draws the floating state for the explorer product only, and EventEntry defaults to the explorer variant, so
// the floating state can name its own variant. EventEntry draws no avatar: it shows the event's image or a calendar.
const instance = figma.selectedInstance
const product = instance.getEnum('product', { web: ' variant="web"', explorer: '' })
const state = instance.getEnum('state', {
  read: ' unread={false}',
  unread: ' unread',
  hover: ' unread={false}',
  floating: ' variant="floating" openLabel={openLabel} onOpen={onOpen} onDismiss={onDismiss}'
})
const thumbnail = instance.getBoolean('item-thumbnail#16331:0', { true: ' image={image}', false: '' })
const avatar = instance.getBoolean('avatar#16331:5', { true: '', false: '' })
const titleLayer = instance.findText('New item received!')
const title = titleLayer.type === 'TEXT' ? titleLayer.textContent : ''
const descriptionLayer = instance.findText('Long hair is already in your Backpack.')
const description = descriptionLayer.type === 'TEXT' ? descriptionLayer.textContent : ''
const timeLayer = instance.findText('Now')
const time = timeLayer.type === 'TEXT' ? timeLayer.textContent : ''

export default {
  example: figma.tsx`<EventEntry${product} title="${title}" description="${description}" time="${time}" badge={badge}${thumbnail}${avatar}${state} />`,
  imports: ["import { EventEntry } from '@dcl/one-ui'"],
  id: 'event-entry',
  metadata: { nestable: true }
}
