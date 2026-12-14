// url=<DCL_FIGMA_FILE>?node-id=16727-89
// source=components/Pager/Pager.tsx
// component=Pager
// contract=1
// states=viewport
import figma from 'figma'

const instance = figma.selectedInstance
// Web is the catalogue; the explorer's pager is the HUD's backpack variant. The catalogue picks the mobile
// counter by itself, where its page numbers do not fit its width.
const variant = instance.getEnum('product', { web: ' variant="catalogue"', explorer: '' })

export default {
  example: figma.tsx`<Pager${variant} page={page} count={count} onChange={setPage} />`,
  imports: ["import { Pager } from '@dcl/one-ui'"],
  id: 'pagination'
}
