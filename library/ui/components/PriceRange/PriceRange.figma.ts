// url=<DCL_FIGMA_FILE>?node-id=16872-385
// source=components/PriceRange/PriceRange.tsx
// component=PriceRange
// contract=1
// states=product,viewport
// Only product=web is built: product=explorer (input-white over an action/secondary slider) has no code yet, so the
// example is the web one for both. The component is fluid, so both viewports are the same code.
import figma from 'figma'
export default {
  example: figma.tsx`<PriceRange min={min} max={max} to="to" slider={slider} ends={ends} />`,
  imports: ["import { PriceRange } from '@dcl/one-ui'"],
  id: 'price-range',
  metadata: { nestable: true }
}
