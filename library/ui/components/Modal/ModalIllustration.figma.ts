// url=<DCL_FIGMA_FILE>?node-id=15916-718
// source=components/Modal/Modal.tsx
// component=Modal
// contract=1
// states=illustration
import figma from 'figma'
// The caller supplies the illustration artwork. All variants share the same dimensions.
export default {
  example: figma.tsx`<Modal title={title} image={<img src={illustration} alt="" width={60} height={60} />} onClose={onClose} />`,
  imports: ["import { Modal } from '@dcl/one-ui'"],
  id: 'ModalIllustration',
  metadata: { nestable: true }
}
