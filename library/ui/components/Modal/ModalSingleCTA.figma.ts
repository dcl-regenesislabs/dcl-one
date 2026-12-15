// url=<DCL_FIGMA_FILE>?node-id=18047-653
// source=components/Modal/Modal.tsx
// component=Modal
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

// The web modal without a title bar and one action: image=false is the 60px illustration (modal-illustration),
// image=true the 262 by 156px picture (modal-image).
const image = instance.getEnum('image', { true: ' image={image}', false: ' image={illustration}' })

export default {
  example: figma.tsx`<Modal title={title} description={description}${image} actions={action} onClose={onClose} closeButton={false} variant="web" />`,
  imports: ["import { Modal } from '@dcl/one-ui'"],
  id: 'web-modal/no-title-bar/image/one-button/desktop'
}
