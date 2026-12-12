// url=<DCL_FIGMA_FILE>?node-id=18047-653
// source=components/Modal/Modal.tsx
// component=Modal
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

// The web modal without a title bar and one action, with or without its image.
const image = instance.getEnum('image', { true: ' image={image}', false: '' })

export default {
  example: figma.tsx`<Modal title={title} description={description}${image} actions={action} onClose={onClose} closeButton={false} />`,
  imports: ["import { Modal } from '@dcl/one-ui'"],
  id: 'web-modal/no-title-bar/image/one-button/desktop'
}
