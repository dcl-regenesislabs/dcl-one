// url=<DCL_FIGMA_FILE>?node-id=16727-57
// source=components/Pager/Pager.tsx
// component=Pager
// contract=1
// states=state,label#16727:0
import figma from 'figma'

const instance = figma.selectedInstance
// A page number is drawn only inside the Pager: `selected` is its current page, and its label comes from
// `page` and `count`.
const variant = instance.getEnum('product', { web: ' variant="catalogue"', explorer: '' })

export default {
  example: figma.tsx`<Pager${variant} page={page} count={count} onChange={setPage} />`,
  imports: ["import { Pager } from '@dcl/one-ui'"],
  id: 'page-number',
  metadata: { nestable: true }
}
