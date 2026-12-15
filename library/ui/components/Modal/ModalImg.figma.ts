// url=<DCL_FIGMA_FILE>?node-id=17027-82341
// source=components/Modal/Modal.tsx
// component=Modal
// contract=1
import figma from 'figma'

// The Explorer modal without a title bar: an image, the text and two actions. The slot is the caller's content.
export default {
  example: figma.tsx`<Modal title={title} description={description} image={image} actions={actions} onClose={onClose} closeButton={false} variant="explorer">{content}</Modal>`,
  imports: ["import { Modal } from '@dcl/one-ui'"],
  id: 'explorer-modal/no-title-bar/image/two-buttons/desktop'
}
