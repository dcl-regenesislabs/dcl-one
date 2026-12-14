// url=<DCL_FIGMA_FILE>?node-id=16726-149
// source=components/PagedRail/PagedRail.tsx
// component=PagedRail
// contract=1
import figma from 'figma'
const instance = figma.selectedInstance

// The set is the pager under a row of cards: `dots`, with a NavArrow over each edge of the cards, or `controls`,
// the NavArrows beside the dots in one pill. The cards are the rail's children.
const pagination = instance.getEnum('type', {
  dots: ' pagination="dots"',
  controls: ' pagination="controls"'
})

export default {
  example: figma.tsx`<PagedRail${pagination} perPage="fit" gap={gap}>{cards}</PagedRail>`,
  imports: ["import { PagedRail } from '@dcl/one-ui'"],
  id: 'pagination-carrousel'
}
